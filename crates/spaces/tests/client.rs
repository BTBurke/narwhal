//! Offline tests against an in-process axum space host.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use atproto_identity::key::{KeyType, generate_key};
use atproto_space::SpaceUri;
use atproto_space::credential::create_space_credential;
use atproto_space::http_signature::{SignedRequest, verify_credential_use};
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use spaces::{Authorize, Client, Credential, Notify};
use url::Url;

const SPACE: &str = "at:space/did:plc:owner/app.bsky.group/default";
const REPO: &str = "did:plc:owner";
const AUTHORITY_DID: &str = "did:plc:authority";
const DELEGATION: &str = "delegation-token";

#[derive(Clone, Default)]
struct Mock(Arc<Mutex<Recorded>>);

#[derive(Default)]
struct Recorded {
    kid: Option<String>,
    credential: Option<String>,
    exp: Option<u64>,
    authorize_body: Option<Value>,
    reads: Vec<ReadRecord>,
    star: Vec<u8>,
    fail_repo: bool,
    ops_calls: usize,
}

struct ReadRecord {
    query: BTreeMap<String, String>,
    authorization: String,
    audience: String,
    signature_input: String,
    signature: String,
}

impl Mock {
    fn with_star(star: Vec<u8>) -> Self {
        let mock = Self::default();
        mock.0.lock().unwrap().star = star;
        mock
    }

    fn failing_repo() -> Self {
        let mock = Self::default();
        mock.0.lock().unwrap().fail_repo = true;
        mock
    }

    fn snapshot(&self) -> Snapshot {
        let recorded = self.0.lock().unwrap();
        Snapshot {
            kid: recorded.kid.clone(),
            credential: recorded.credential.clone(),
            exp: recorded.exp,
            authorize_body: recorded.authorize_body.clone(),
            reads: recorded
                .reads
                .iter()
                .map(|read| ReadRecord {
                    query: read.query.clone(),
                    authorization: read.authorization.clone(),
                    audience: read.audience.clone(),
                    signature_input: read.signature_input.clone(),
                    signature: read.signature.clone(),
                })
                .collect(),
        }
    }
}

struct Snapshot {
    kid: Option<String>,
    credential: Option<String>,
    exp: Option<u64>,
    authorize_body: Option<Value>,
    reads: Vec<ReadRecord>,
}

async fn start(mock: Mock) -> Url {
    let app = Router::new()
        .route(
            "/xrpc/com.atproto.space.authorizeSpaceSync",
            post(authorize),
        )
        .route("/xrpc/com.atproto.space.getRepo", get(get_repo))
        .route("/xrpc/com.atproto.space.listRepoOps", get(list_repo_ops))
        .route(
            "/xrpc/com.atproto.space.getLatestCommit",
            get(get_latest_commit),
        )
        .route("/xrpc/com.atproto.space.getBlob", get(get_blob))
        .with_state(mock);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("local address");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });
    Url::parse(&format!("http://{addr}")).expect("base url")
}

async fn authorize(State(mock): State<Mock>, Json(body): Json<Value>) -> Response {
    let space = body["space"].as_str().expect("space").to_string();
    let space = SpaceUri::parse(&space).expect("a space URI");
    let kid = body["credentialKey"]
        .as_str()
        .expect("credentialKey")
        .to_string();
    let authority_key = generate_key(KeyType::P256Private).expect("authority key");
    let minted = create_space_credential(AUTHORITY_DID, &space, &kid, None, &authority_key, 600)
        .expect("credential");
    {
        let mut recorded = mock.0.lock().unwrap();
        recorded.kid = Some(kid);
        recorded.credential = Some(minted.token.clone());
        recorded.exp = Some(minted.claims.exp);
        recorded.authorize_body = Some(body);
    }
    (
        StatusCode::OK,
        Json(json!({ "credential": minted.token, "spaceRev": "3khead" })),
    )
        .into_response()
}

async fn get_repo(
    State(mock): State<Mock>,
    headers: HeaderMap,
    Query(query): Query<BTreeMap<String, String>>,
) -> Response {
    record(&mock, &headers, &query);
    let (star, fail) = {
        let recorded = mock.0.lock().unwrap();
        (recorded.star.clone(), recorded.fail_repo)
    };
    if fail {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({
                "error": "RepoNotFound",
                "message": format!("the token was secret {DELEGATION}"),
            })),
        )
            .into_response();
    }
    (StatusCode::OK, Bytes::from(star)).into_response()
}

async fn list_repo_ops(
    State(mock): State<Mock>,
    headers: HeaderMap,
    Query(query): Query<BTreeMap<String, String>>,
) -> Response {
    record(&mock, &headers, &query);
    let call = {
        let mut recorded = mock.0.lock().unwrap();
        recorded.ops_calls += 1;
        recorded.ops_calls
    };
    let repo = query.get("repo").cloned().unwrap_or_default();
    let space = query.get("space").cloned().unwrap_or_default();
    let body = if call == 1 {
        json!({
            "ops": [{
                "rev": "3kfirst",
                "collection": "app.bsky.feed.post",
                "rkey": "first",
                "cid": "bafyfirst",
            }],
            "cursor": "page-2",
        })
    } else {
        json!({
            "ops": [{
                "rev": "3khead",
                "collection": "app.bsky.feed.post",
                "rkey": "second",
                "cid": "bafysecond",
                "prev": "bafyfirst",
            }],
            "commit": {
                "ver": 1,
                "repo": repo,
                "space": space,
                "rev": "3khead",
                "data": { "$bytes": "q83v" },
            },
        })
    };
    (StatusCode::OK, Json(body)).into_response()
}

async fn get_latest_commit(
    State(mock): State<Mock>,
    headers: HeaderMap,
    Query(query): Query<BTreeMap<String, String>>,
) -> Response {
    record(&mock, &headers, &query);
    let repo = query.get("repo").cloned().unwrap_or_default();
    let space = query.get("space").cloned().unwrap_or_default();
    (
        StatusCode::OK,
        Json(json!({
            "commit": {
                "ver": 1,
                "repo": repo,
                "space": space,
                "rev": "3khead",
                "data": { "$bytes": "q83v" },
            },
        })),
    )
        .into_response()
}

async fn get_blob(
    State(mock): State<Mock>,
    headers: HeaderMap,
    Query(query): Query<BTreeMap<String, String>>,
) -> Response {
    record(&mock, &headers, &query);
    (StatusCode::OK, Bytes::from_static(b"blob bytes")).into_response()
}

fn record(mock: &Mock, headers: &HeaderMap, query: &BTreeMap<String, String>) {
    let mut recorded = mock.0.lock().unwrap();
    recorded.reads.push(ReadRecord {
        query: query.clone(),
        authorization: header(headers, "authorization"),
        audience: header(headers, "atproto-space-audience"),
        signature_input: header(headers, "signature-input"),
        signature: header(headers, "signature"),
    });
}

fn header(headers: &HeaderMap, name: &str) -> String {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

async fn credential(client: &Client, base: &Url) -> Credential {
    client
        .authorize(
            base,
            Authorize {
                space: SPACE,
                delegation_token: DELEGATION,
                notify: None,
            },
        )
        .await
        .expect("authorize")
}

#[tokio::test]
async fn authorize_sends_the_lexicon_fields_and_reads_the_expiry() {
    let mock = Mock::default();
    let base = start(mock.clone()).await;
    let client = Client::new(reqwest::Client::new());

    let credential = client
        .authorize(
            &base,
            Authorize {
                space: SPACE,
                delegation_token: DELEGATION,
                notify: Some(Notify {
                    endpoint: "https://sync.example/hook",
                    token: "hook-token",
                }),
            },
        )
        .await
        .expect("authorize");

    assert_eq!(credential.space(), SPACE);
    assert_eq!(credential.audience(), AUTHORITY_DID);

    let state = mock.snapshot();
    let body = state.authorize_body.expect("the request body");
    assert_eq!(body["space"], SPACE);
    assert_eq!(body["delegationToken"], DELEGATION);
    let kid = body["credentialKey"].as_str().expect("credentialKey");
    atproto_space::credential::validate_cnf_kid(kid).expect("a P-256 public did:key");
    assert_eq!(body["notify"]["endpoint"], "https://sync.example/hook");
    assert_eq!(body["notify"]["token"], "hook-token");

    let expires_at =
        jiff::Timestamp::from_second(i64::try_from(state.exp.expect("exp")).unwrap()).unwrap();
    assert_eq!(credential.expires_at(), expires_at);

    // Neither the credential nor the key reaches Debug.
    let token = state.credential.expect("the minted token");
    let debug = format!("{credential:?}");
    assert!(!debug.contains(&token), "{debug}");
    assert!(!debug.contains("did:key:"), "{debug}");
}

#[tokio::test]
async fn every_read_presents_a_valid_credential_signature() {
    let mock = Mock::default();
    let base = start(mock.clone()).await;
    let client = Client::new(reqwest::Client::new());
    let credential = credential(&client, &base).await;

    client
        .get_repo(&credential, &base, REPO)
        .await
        .expect("repo");
    client
        .list_repo_ops(&credential, &base, REPO, None, None)
        .await
        .expect("ops");
    client
        .get_latest_commit(&credential, &base, REPO)
        .await
        .expect("commit");
    client
        .get_blob(&credential, &base, REPO, "bafyblob")
        .await
        .expect("blob");

    let state = mock.snapshot();
    let kid = state.kid.expect("the credential key");
    assert_eq!(state.reads.len(), 4);
    for read in &state.reads {
        assert!(
            read.authorization.starts_with("Atproto-Space-Credential "),
            "{}",
            read.authorization
        );
        assert_eq!(read.audience, REPO);
        verify_credential_use(
            &SignedRequest {
                authorization: &read.authorization,
                audience: &read.audience,
                signature_input: &read.signature_input,
                signature: &read.signature,
            },
            &kid,
        )
        .unwrap_or_else(|error| panic!("signature: {error}"));
    }
}

#[tokio::test]
async fn list_repo_ops_pages_until_the_page_with_the_head_commit() {
    let mock = Mock::default();
    let base = start(mock.clone()).await;
    let client = Client::new(reqwest::Client::new());
    let credential = credential(&client, &base).await;

    let first = client
        .list_repo_ops(&credential, &base, REPO, Some("3kexport"), None)
        .await
        .expect("first page");
    assert_eq!(first.ops.len(), 1);
    assert_eq!(first.ops[0].rev, "3kfirst");
    assert_eq!(first.cursor.as_deref(), Some("page-2"));
    assert!(first.commit.is_none());

    let second = client
        .list_repo_ops(
            &credential,
            &base,
            REPO,
            Some("3kexport"),
            first.cursor.as_deref(),
        )
        .await
        .expect("second page");
    assert_eq!(second.ops.len(), 1);
    assert_eq!(second.ops[0].rev, "3khead");
    assert_eq!(second.cursor, None);
    let commit = second.commit.expect("the head commit");
    assert_eq!(commit.rev, "3khead");
    assert_eq!(commit.repo, REPO);
    assert_eq!(commit.space, SPACE);

    let state = mock.snapshot();
    assert_eq!(state.reads.len(), 2);
    assert_eq!(
        state.reads[0].query.get("since").map(String::as_str),
        Some("3kexport")
    );
    assert_eq!(state.reads[0].query.get("cursor"), None);
    assert_eq!(
        state.reads[1].query.get("cursor").map(String::as_str),
        Some("page-2")
    );
}

#[tokio::test]
async fn renew_due_starts_sixty_seconds_before_expiry() {
    let mock = Mock::default();
    let base = start(mock).await;
    let client = Client::new(reqwest::Client::new());
    let credential = credential(&client, &base).await;
    let expiry = credential.expires_at().as_second();
    let before = |seconds: i64| jiff::Timestamp::from_second(expiry - seconds).unwrap();

    assert!(!credential.renew_due(before(61)));
    assert!(credential.renew_due(before(60)));
    assert!(credential.renew_due(before(59)));
}

#[tokio::test]
async fn get_repo_returns_the_archive_byte_for_byte() {
    let Some(star) = mail_testdata() else {
        return;
    };
    let mock = Mock::with_star(star.clone());
    let base = start(mock).await;
    let client = Client::new(reqwest::Client::new());
    let credential = credential(&client, &base).await;

    assert_eq!(
        client
            .get_repo(&credential, &base, REPO)
            .await
            .expect("repo"),
        star
    );
}

#[tokio::test]
async fn an_xrpc_error_names_the_method_status_and_code() {
    let mock = Mock::failing_repo();
    let base = start(mock).await;
    let client = Client::new(reqwest::Client::new());
    let credential = credential(&client, &base).await;

    let error = client
        .get_repo(&credential, &base, REPO)
        .await
        .expect_err("the host refused");
    let message = error.to_string();
    assert!(message.contains("com.atproto.space.getRepo"), "{message}");
    assert!(message.contains("404"), "{message}");
    assert!(message.contains("RepoNotFound"), "{message}");
    // A server message is not this crate's to put in a log.
    assert!(!message.contains(DELEGATION), "{message}");
}

/// `$MAIL_TESTDATA/comail/repo-4.star`, when the private capture is present.
fn mail_testdata() -> Option<Vec<u8>> {
    let root = std::env::var_os("MAIL_TESTDATA")?;
    std::fs::read(std::path::Path::new(&root).join("comail/repo-4.star")).ok()
}
