//! Offline tests against an in-process axum space host.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use atproto_identity::key::{KeyData, KeyType, generate_key, to_public};
use atproto_space::credential::create_space_credential;
use atproto_space::http_signature::{SignedRequest, verify_credential_use};
use atproto_space::kem::decapsulate;
use atproto_space::mac::{MacProfile, commit_mac_headers, parse_mac_request};
use atproto_space::sync::{
    SerializedRecord, read_repo_star_full, serialize_repo, verify_repo_star_full,
};
use atproto_space::{Commit, LtHash, SetHash, SpaceUri};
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
/// The synthetic archive's rev: archives need a real TID.
const ARCHIVE_REV: &str = "3mwcj3b6uak2f";

#[derive(Clone)]
struct Mock(Arc<Mutex<Recorded>>);

impl Default for Mock {
    fn default() -> Self {
        let kem = generate_key(KeyType::P256Private).expect("KEM key");
        Mock(Arc::new(Mutex::new(Recorded {
            host_kem: Some(kem.clone()),
            author_kem: Some(kem),
            star: synthetic_star(),
            ..Recorded::default()
        })))
    }
}

#[derive(Default)]
struct Recorded {
    /// The KEM key the host derives MAC secrets with, and the author's key the
    /// client is told about: the same key unless a test makes them differ.
    host_kem: Option<KeyData>,
    author_kem: Option<KeyData>,
    page_without_commit: bool,
    tampered_value: bool,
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

    /// A host holding another KEM key than the author's published one.
    fn with_other_host_kem() -> Self {
        let mock = Self::default();
        mock.0.lock().unwrap().host_kem =
            Some(generate_key(KeyType::P256Private).expect("KEM key"));
        mock
    }

    fn set(&self, change: impl FnOnce(&mut Recorded)) {
        change(&mut self.0.lock().unwrap());
    }

    /// The author's public KEM key, as a client finds it in the DID document.
    fn author_kem(&self) -> KeyData {
        to_public(self.0.lock().unwrap().author_kem.as_ref().unwrap()).expect("public key")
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
    let commit = read_repo_star_full(star.as_slice())
        .await
        .expect("the mock's archive")
        .commit;
    (
        StatusCode::OK,
        mac_headers(&mock, &headers, &commit),
        Bytes::from(star),
    )
        .into_response()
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
    let (without_commit, tampered) = {
        let recorded = mock.0.lock().unwrap();
        (recorded.page_without_commit, recorded.tampered_value)
    };
    let commit = Commit {
        ver: 1,
        repo,
        space,
        rev: "3khead".to_string(),
        data: vec![0xab, 0xcd, 0xef],
    };
    let mut value = second_value();
    let cid = atproto_dasl::atproto_json::compute_cid(&value)
        .expect("cid")
        .to_string();
    if tampered {
        value["text"] = json!("not what was committed");
    }
    let mut body = if call == 1 {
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
                "cid": cid,
                "prev": "bafyfirst",
                "value": value,
            }],
        })
    };
    if !without_commit {
        body["commit"] = serde_json::to_value(&commit).expect("commit");
    }
    (
        StatusCode::OK,
        mac_headers(&mock, &headers, &commit),
        Json(body),
    )
        .into_response()
}

/// The value the second page inlines.
fn second_value() -> Value {
    json!({ "$type": "app.bsky.feed.post", "text": "second" })
}

/// Answer an `Accept-Signature` commit MAC request as a host does: derive the
/// secret with the host's KEM key, MAC the commit header.
fn mac_headers(mock: &Mock, headers: &HeaderMap, commit: &Commit) -> HeaderMap {
    let mut out = HeaderMap::new();
    let accept = headers
        .get("accept-signature")
        .and_then(|value| value.to_str().ok());
    let Some(request) = parse_mac_request(accept, MacProfile::Commit).expect("a MAC request")
    else {
        return out;
    };
    let kem = mock
        .0
        .lock()
        .unwrap()
        .host_kem
        .clone()
        .expect("host KEM key");
    let secret = decapsulate(&kem, &request.key_share).expect("the shared secret");
    let mac = commit_mac_headers(commit, &request, &secret).expect("MAC headers");
    out.insert(mac.covered_name, mac.covered.parse().unwrap());
    out.insert("signature-input", mac.signature_input.parse().unwrap());
    out.insert("signature", mac.signature.parse().unwrap());
    out
}

/// A one-record archive of `REPO` in `SPACE`, with a commit its records fold to.
fn synthetic_star() -> Vec<u8> {
    let record =
        SerializedRecord::encode("app.bsky.feed.post", "first", &second_value()).expect("record");
    let mut hash = LtHash::empty();
    hash.add(format!("{}/{}/{}", record.collection, record.rkey, record.cid).as_bytes());
    let commit = Commit {
        ver: 1,
        repo: REPO.to_string(),
        space: SPACE.to_string(),
        rev: ARCHIVE_REV.to_string(),
        data: hash.digest(),
    };
    serialize_repo(&commit, [record]).expect("archive")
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

    let kem = mock.author_kem();
    client
        .get_repo(&credential, &base, REPO, &kem)
        .await
        .expect("repo");
    client
        .list_repo_ops(&credential, &base, REPO, None, None, &kem)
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

    let kem = mock.author_kem();

    let first = client
        .list_repo_ops(&credential, &base, REPO, Some("3kexport"), None, &kem)
        .await
        .expect("first page");
    assert_eq!(first.ops.len(), 1);
    assert_eq!(first.ops[0].op.rev, "3kfirst");
    assert_eq!(first.ops[0].checked_value().expect("no value"), None);
    assert_eq!(first.cursor.as_deref(), Some("page-2"));

    let second = client
        .list_repo_ops(
            &credential,
            &base,
            REPO,
            Some("3kexport"),
            first.cursor.as_deref(),
            &kem,
        )
        .await
        .expect("second page");
    assert_eq!(second.ops.len(), 1);
    assert_eq!(second.ops[0].op.rev, "3khead");
    assert_eq!(
        second.ops[0]
            .checked_value()
            .expect("a value matching its CID"),
        Some(&second_value())
    );
    assert_eq!(second.cursor, None);
    assert_eq!(second.commit.rev, "3khead");
    second
        .verify_commit(SPACE, REPO)
        .expect("the commit MAC verifies");
    assert!(second.verify_commit(SPACE, "did:plc:someone-else").is_err());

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
    let kem = mock.author_kem();
    let base = start(mock).await;
    let client = Client::new(reqwest::Client::new());
    let credential = credential(&client, &base).await;

    assert_eq!(
        client
            .get_repo(&credential, &base, REPO, &kem)
            .await
            .expect("repo")
            .star,
        star
    );
}

#[tokio::test]
async fn get_repo_answers_with_what_verifies_its_commit_mac() {
    let mock = Mock::default();
    let kem = mock.author_kem();
    let base = start(mock).await;
    let client = Client::new(reqwest::Client::new());
    let credential = credential(&client, &base).await;

    let archive = client
        .get_repo(&credential, &base, REPO, &kem)
        .await
        .expect("repo");
    let repo = verify_repo_star_full(archive.star.as_slice(), &archive.verify)
        .await
        .expect("the archive and its MAC verify");
    assert_eq!(repo.commit.rev, ARCHIVE_REV);
}

#[tokio::test]
async fn a_mac_from_another_kem_key_does_not_verify() {
    let mock = Mock::with_other_host_kem();
    let kem = mock.author_kem();
    let base = start(mock.clone()).await;
    let client = Client::new(reqwest::Client::new());
    let credential = credential(&client, &base).await;

    let archive = client
        .get_repo(&credential, &base, REPO, &kem)
        .await
        .expect("repo");
    assert!(
        verify_repo_star_full(archive.star.as_slice(), &archive.verify)
            .await
            .is_err()
    );
    let page = client
        .list_repo_ops(&credential, &base, REPO, None, Some("page-2"), &kem)
        .await
        .expect("a page");
    assert!(page.verify_commit(SPACE, REPO).is_err());
}

#[tokio::test]
async fn a_value_that_is_not_the_committed_one_is_refused() {
    let mock = Mock::default();
    mock.set(|recorded| {
        recorded.tampered_value = true;
        recorded.ops_calls = 1;
    });
    let kem = mock.author_kem();
    let base = start(mock).await;
    let client = Client::new(reqwest::Client::new());
    let credential = credential(&client, &base).await;

    let page = client
        .list_repo_ops(&credential, &base, REPO, None, Some("page-2"), &kem)
        .await
        .expect("a page");
    let error = page.ops[0].checked_value().expect_err("a tampered value");
    assert!(
        error.to_string().contains("app.bsky.feed.post/second"),
        "{error}"
    );
}

#[tokio::test]
async fn a_page_without_a_commit_is_an_error() {
    let mock = Mock::default();
    mock.set(|recorded| recorded.page_without_commit = true);
    let kem = mock.author_kem();
    let base = start(mock).await;
    let client = Client::new(reqwest::Client::new());
    let credential = credential(&client, &base).await;

    let error = client
        .list_repo_ops(&credential, &base, REPO, None, None, &kem)
        .await
        .expect_err("no commit");
    assert!(error.to_string().contains("without a commit"), "{error}");
}

#[test]
fn the_kem_key_comes_from_the_did_document() {
    let kem = generate_key(KeyType::P256Private).expect("key");
    let public = to_public(&kem).expect("public").to_string();
    let multibase = public.strip_prefix("did:key:").expect("did:key");
    let document = json!({
        "id": REPO,
        "verificationMethod": [
            { "id": format!("{REPO}#atproto"), "type": "Multikey",
              "publicKeyMultibase": "zQ3shhfKerQhv92aPkHEk6Az57EeNV7mWa4kePpKVCYbZZE8n" },
            { "id": format!("{REPO}#atproto_kem"), "type": "Multikey",
              "publicKeyMultibase": multibase },
        ],
    });
    assert_eq!(
        spaces::kem_key(&document).expect("the KEM key").to_string(),
        public
    );
    let without = json!({ "id": REPO, "verificationMethod": [] });
    assert!(spaces::kem_key(&without).is_err());
}

#[tokio::test]
async fn an_xrpc_error_names_the_method_status_and_code() {
    let mock = Mock::failing_repo();
    let mock_kem = mock.author_kem();
    let base = start(mock).await;
    let client = Client::new(reqwest::Client::new());
    let credential = credential(&client, &base).await;

    let error = client
        .get_repo(&credential, &base, REPO, &mock_kem)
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
