//! The worker against the real sign-in server (in process, as
//! `crates/signin/tests` does) and a mock space host that serves a synthetic
//! comail repo. Every network test has a timeout.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use atproto_identity::key::{KeyData, KeyType, generate_key, to_public};
use atproto_space::SpaceUri;
use atproto_space::commit::Commit;
use atproto_space::credential::create_space_credential;
use atproto_space::kem::decapsulate;
use atproto_space::mac::{MacProfile, commit_mac_headers, parse_mac_request};
use atproto_space::set_hash::{LtHash, SetHash, record_element_bytes};
use atproto_space::sync::{RepoOp, SerializedRecord, serialize_repo};
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use comail::{Batch, Entry, Mailbox, Record as ComailRecord, Role};
use mailsync::{BodyRequests, Event, Failure, Settings, Worker};
use narwhal_server::authz::{ACCESS_LIFETIME, APP_CLIENT_ID};
use narwhal_server::keys::Sealer;
use narwhal_server::upstream::{SessionInfo, now};
use narwhal_server::{AppState, Config, Store, router};
use serde_json::{Value, json};
use signin::{Authorize, ManualClock, MemoryStorage, Record as SignInRecord, SignIn, Storage};
use url::Url;

const DID: &str = "did:plc:mailtest1234567890abcdef";
const ACCOUNT: &str = "default";
const HANDLE: &str = "someone.example";
const START: i64 = 1_000_000;
const AUTHORITY_DID: &str = "did:plc:authority";
const CREATED_AT: &str = "2026-12-01T09:00:00Z";
const START_REV: &str = "3mwcj3b6uak2f";
const NEXT_REV: &str = "3mwcj3b6uak2g";

async fn with_timeout<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(40), future)
        .await
        .expect("the test timed out")
}

// --- the real sign-in server, in process ---------------------------------

struct Harness {
    issuer: String,
    state: AppState,
    _server: tokio::task::JoinHandle<()>,
}

async fn start_server() -> Harness {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let issuer = format!("http://127.0.0.1:{port}");
    let config = Config {
        bind: "127.0.0.1:0".parse().unwrap(),
        public_url: Some(issuer.clone()),
        data_dir: std::path::PathBuf::new(),
        dev: false,
        dns: vec![],
    };
    let state = AppState::new(config, Store::in_memory([7; 32]).unwrap()).unwrap();
    let app = router(state.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Harness {
        issuer,
        state,
        _server: server,
    }
}

// --- a fake PDS that issues delegation tokens -----------------------------

#[derive(Clone, Default)]
struct Pds(Arc<Mutex<Vec<BTreeMap<String, String>>>>);

async fn start_pds() -> (Url, Pds) {
    let pds = Pds::default();
    let app = Router::new()
        .route(
            "/xrpc/com.atproto.space.getDelegationToken",
            get(pds_delegation),
        )
        .with_state(pds.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (Url::parse(&format!("http://{addr}")).unwrap(), pds)
}

async fn pds_delegation(
    State(pds): State<Pds>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Response {
    pds.0.lock().unwrap().push(query);
    Json(json!({ "token": "delegation-token" })).into_response()
}

// --- sign-in, with a PDS session pointing at the fake PDS -----------------

fn request_uri(url: &str) -> String {
    let url = reqwest::Url::parse(url).unwrap();
    url.query_pairs()
        .find(|(name, _)| name == "request_uri")
        .map(|(_, value)| value.into_owned())
        .expect("the authorization URL names a pushed request")
}

fn spawn_sign_in(
    client: Arc<SignIn>,
) -> (
    tokio::sync::mpsc::UnboundedReceiver<Authorize>,
    tokio::task::JoinHandle<signin::Result<signin::SignedIn>>,
) {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        client
            .sign_in(ACCOUNT, HANDLE, move |authorize| {
                sender
                    .send(authorize.clone())
                    .map_err(|_| signin::Error::Browser)
            })
            .await
    });
    (receiver, task)
}

/// What the server does after the user approves at their PDS: store the
/// session (pointing at the fake PDS), then issue the app's one-time code.
async fn issue_code(harness: &Harness, authorize: &Authorize, pds: &Url) -> String {
    let pending = harness
        .state
        .authz
        .as_ref()
        .unwrap()
        .pending(APP_CLIENT_ID, &request_uri(&authorize.url))
        .await
        .unwrap();
    let session = SessionInfo {
        id: format!("session-{}", pending.id),
        did: DID.into(),
        pds: pds.as_str().trim_end_matches('/').to_owned(),
        scope: "atproto".into(),
    };
    let secrets = json!({
        "dpop_key": generate_key(KeyType::P256Private).unwrap().to_string(),
        "access_token": "pds-access-token",
        "refresh_token": "pds-refresh-token",
    });
    let sealed = Sealer::new(harness.state.store.secret())
        .seal(
            &format!("upstream-session:{}", session.id),
            &serde_json::to_vec(&secrets).unwrap(),
        )
        .unwrap();
    let s = session.clone();
    let expires = now() + 3600;
    harness
        .state
        .store
        .with_db(move |db| {
            db.execute(
                "INSERT INTO upstream_sessions (id, did, pds, issuer, scope, secrets, access_expires_at, created_at, refreshed_at)
                 VALUES (?1, ?2, ?3, 'https://pds.example', ?4, ?5, ?6, ?6, ?6)",
                rusqlite::params![s.id, s.did, s.pds, s.scope, sealed, expires],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    harness
        .state
        .authz
        .as_ref()
        .unwrap()
        .issue_code(&pending.id, &session)
        .await
        .unwrap()
}

async fn follow(url: &str) -> reqwest::Response {
    reqwest::Client::new().get(url).send().await.unwrap()
}

async fn signed_in(
    harness: &Harness,
    pds: &Url,
) -> (
    Arc<SignIn>,
    SignInRecord,
    Arc<ManualClock>,
    Arc<MemoryStorage>,
) {
    let storage = Arc::new(MemoryStorage::new());
    let clock = Arc::new(ManualClock::new(START));
    let client = Arc::new(
        SignIn::new(&harness.issuer, storage.clone())
            .unwrap()
            .with_clock(clock.clone())
            .with_callback_timeout(Duration::from_secs(5)),
    );
    let (mut browser, task) = spawn_sign_in(client.clone());
    let authorize = browser.recv().await.expect("the client opened a URL");
    let code_url = issue_code(harness, &authorize, pds).await;
    assert_eq!(follow(&code_url).await.status(), 200);
    let signed = task.await.unwrap().unwrap();
    assert_eq!(signed.did, DID);
    let record = storage.load(ACCOUNT).unwrap().unwrap();
    (client, record, clock, storage)
}

// --- the synthetic mailbox ------------------------------------------------

fn raw(seq: usize) -> Vec<u8> {
    format!(
        "From: Sender {seq} <s{seq}@example.com>\r\n\
         To: Me <me@example.com>\r\n\
         Subject: Subject {seq}\r\n\
         Date: Tue, 08 Dec 2026 14:0{seq}:00 +0000\r\n\
         Message-ID: <{seq}@example.com>\r\n\
         \r\n\
         Hello number {seq}.\r\n\
         A second line of body text.\r\n"
    )
    .into_bytes()
}

fn cid(record: &ComailRecord) -> String {
    atproto_dasl::atproto_json::compute_cid(&record.to_value())
        .expect("record encodes")
        .to_string()
}

fn merge(entries: &mut Vec<Entry>, batch: &Batch) {
    for (rkey, record) in &batch.writes {
        if let Some(entry) = entries
            .iter_mut()
            .find(|entry| entry.rkey == *rkey && entry.record.collection() == record.collection())
        {
            entry.record = record.clone();
        } else {
            entries.push(Entry {
                rkey: rkey.clone(),
                record: record.clone(),
            });
        }
    }
}

struct Fixture {
    entries: Vec<Entry>,
    /// `(logical id, body CID, raw bytes)`.
    messages: Vec<(String, String, Vec<u8>)>,
    archive: String,
}

fn fixture() -> Fixture {
    let mut entries = comail::intent::standard_folders(DID, CREATED_AT)
        .unwrap()
        .writes
        .iter()
        .map(|(rkey, record)| Entry {
            rkey: rkey.clone(),
            record: record.clone(),
        })
        .collect::<Vec<_>>();
    let archive = comail::ids::standard_folder_id(DID, Role::Archive);
    let mut messages = Vec::new();
    for seq in 0..3 {
        let raw = raw(seq);
        let at = format!("2026-12-0{}T10:00:00Z", seq + 1);
        let batch =
            comail::intent::store_inbound(DID, &raw, comail::BlobRef::for_message(&raw), &at)
                .unwrap();
        let logical = match &batch.writes[0].1 {
            ComailRecord::Message(message) => message.logical_message_id.clone(),
            _ => unreachable!(),
        };
        let blob = comail::BlobRef::for_message(&raw).link.cid;
        messages.push((logical, blob, raw));
        merge(&mut entries, &batch);
    }
    let mailbox = Mailbox::reduce(DID, entries.clone());
    let change = comail::intent::change(
        DID,
        &mailbox.messages[&messages[2].0],
        "move-archive",
        &comail::Change::move_to(archive.clone()),
        "2026-12-04T10:00:00Z",
        "snapshot",
    )
    .unwrap();
    merge(&mut entries, &change);
    Fixture {
        entries,
        messages,
        archive,
    }
}

// --- the mock space host --------------------------------------------------

#[derive(Clone)]
struct Mock(Arc<Mutex<RepoState>>);

struct RepoState {
    host_kem: KeyData,
    entries: Vec<Entry>,
    /// The state at `previous_rev`, for the ops between it and `entries`.
    previous: Vec<Entry>,
    rev: String,
    previous_rev: String,
    blobs: BTreeMap<String, Vec<u8>>,
    blob_requests: Vec<String>,
    repo_calls: usize,
    ops_calls: usize,
    fail_status: Option<u16>,
    bad_head: bool,
}

impl Mock {
    fn new(fixture: &Fixture) -> Mock {
        let blobs = fixture
            .messages
            .iter()
            .map(|(_, cid, raw)| (cid.clone(), raw.clone()))
            .collect();
        Mock(Arc::new(Mutex::new(RepoState {
            host_kem: generate_key(KeyType::P256Private).expect("KEM key"),
            entries: fixture.entries.clone(),
            previous: Vec::new(),
            rev: START_REV.into(),
            previous_rev: String::new(),
            blobs,
            blob_requests: Vec::new(),
            repo_calls: 0,
            ops_calls: 0,
            fail_status: None,
            bad_head: false,
        })))
    }

    fn author_kem(&self) -> KeyData {
        to_public(&self.0.lock().unwrap().host_kem).expect("public key")
    }

    /// Make `entries` the repo's new state; the old state becomes the `since`
    /// baseline for the next incremental listing.
    fn advance(&self, entries: Vec<Entry>, rev: &str) {
        let mut state = self.0.lock().unwrap();
        state.previous = std::mem::take(&mut state.entries);
        state.previous_rev = std::mem::replace(&mut state.rev, rev.to_owned());
        state.entries = entries;
    }

    fn add_blob(&self, cid: &str, bytes: &[u8]) {
        self.0
            .lock()
            .unwrap()
            .blobs
            .insert(cid.to_owned(), bytes.to_vec());
    }

    fn set(&self, change: impl FnOnce(&mut RepoState)) {
        change(&mut self.0.lock().unwrap());
    }

    fn state(&self) -> std::sync::MutexGuard<'_, RepoState> {
        self.0.lock().unwrap()
    }
}

async fn start_mock(mock: Mock) -> Url {
    let app = Router::new()
        .route(
            "/xrpc/com.atproto.space.authorizeSpaceSync",
            post(authorize),
        )
        .route("/xrpc/com.atproto.space.getRepo", get(get_repo))
        .route("/xrpc/com.atproto.space.listRepoOps", get(list_repo_ops))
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

async fn authorize(State(_mock): State<Mock>, Json(body): Json<Value>) -> Response {
    let space = body["space"].as_str().expect("space");
    let space = SpaceUri::parse(space).expect("a space URI");
    let kid = body["credentialKey"]
        .as_str()
        .expect("credentialKey")
        .to_string();
    let authority_key = generate_key(KeyType::P256Private).expect("authority key");
    let minted = create_space_credential(AUTHORITY_DID, &space, &kid, None, &authority_key, 600)
        .expect("credential");
    (
        StatusCode::OK,
        Json(json!({ "credential": minted.token, "spaceRev": "3khead" })),
    )
        .into_response()
}

async fn get_repo(
    State(mock): State<Mock>,
    headers: HeaderMap,
    Query(_query): Query<BTreeMap<String, String>>,
) -> Response {
    let (fail, star, commit) = {
        let mut state = mock.0.lock().unwrap();
        state.repo_calls += 1;
        let fail = state.fail_status;
        let commit = commit_for(&state.entries, &state.rev, false);
        let star = star_for(&state.entries, &commit);
        (fail, star, commit)
    };
    if let Some(status) = fail {
        return (
            StatusCode::from_u16(status).unwrap(),
            Json(json!({ "error": "Unavailable" })),
        )
            .into_response();
    }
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
    Query(_query): Query<BTreeMap<String, String>>,
) -> Response {
    let (fail, ops, commit) = {
        let mut state = mock.0.lock().unwrap();
        state.ops_calls += 1;
        let fail = state.fail_status;
        let commit = commit_for(&state.entries, &state.rev, state.bad_head);
        let ops = diff(&state.previous, &state.entries, &state.rev);
        (fail, ops, commit)
    };
    if let Some(status) = fail {
        return (
            StatusCode::from_u16(status).unwrap(),
            Json(json!({ "error": "Unavailable" })),
        )
            .into_response();
    }
    let ops: Vec<Value> = ops
        .iter()
        .map(|(op, value)| {
            let mut object = serde_json::to_value(op).expect("op");
            if let Some(value) = value {
                object["value"] = value.clone();
            }
            object
        })
        .collect();
    (
        StatusCode::OK,
        mac_headers(&mock, &headers, &commit),
        Json(json!({ "ops": ops, "commit": commit })),
    )
        .into_response()
}

async fn get_blob(
    State(mock): State<Mock>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Response {
    let cid = query.get("cid").cloned().unwrap_or_default();
    let bytes = {
        let mut state = mock.0.lock().unwrap();
        state.blob_requests.push(cid.clone());
        state.blobs.get(&cid).cloned()
    };
    match bytes {
        Some(bytes) => (StatusCode::OK, Bytes::from(bytes)).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "BlobNotFound" })),
        )
            .into_response(),
    }
}

fn commit_for(entries: &[Entry], rev: &str, wrong_data: bool) -> Commit {
    let mut hash = LtHash::empty();
    for entry in entries {
        let cid = cid(&entry.record);
        hash.add(&record_element_bytes(
            entry.record.collection(),
            &entry.rkey,
            &cid,
        ));
    }
    Commit {
        ver: 1,
        repo: DID.to_owned(),
        space: comail::mailbox_space(DID),
        rev: rev.to_owned(),
        data: if wrong_data {
            vec![0; 32]
        } else {
            hash.digest()
        },
    }
}

fn star_for(entries: &[Entry], commit: &Commit) -> Vec<u8> {
    let mut sorted = entries.to_vec();
    sorted.sort_by(|a, b| (a.record.collection(), &a.rkey).cmp(&(b.record.collection(), &b.rkey)));
    let records = sorted.iter().map(|entry| {
        // Encode through the JSON-to-DAG-CBOR path, so a blob reference's
        // `$link` becomes a link (the CID the op and the commit use).
        let bytes = atproto_dasl::atproto_json::to_vec(&entry.record.to_value()).expect("record");
        SerializedRecord::from_block(entry.record.collection(), &entry.rkey, bytes)
    });
    serialize_repo(commit, records).expect("archive")
}

fn diff(previous: &[Entry], current: &[Entry], rev: &str) -> Vec<(RepoOp, Option<Value>)> {
    let index = |entries: &[Entry]| {
        entries
            .iter()
            .map(|entry| {
                (
                    (entry.record.collection().to_owned(), entry.rkey.clone()),
                    (cid(&entry.record), entry.record.to_value()),
                )
            })
            .collect::<BTreeMap<_, _>>()
    };
    let previous = index(previous);
    let current = index(current);
    let mut ops = Vec::new();
    for ((collection, rkey), (cid, value)) in &current {
        match previous.get(&(collection.clone(), rkey.clone())) {
            None => ops.push((
                RepoOp {
                    rev: rev.to_owned(),
                    collection: collection.clone(),
                    rkey: rkey.clone(),
                    cid: Some(cid.clone()),
                    prev: None,
                },
                Some(value.clone()),
            )),
            Some((old, _)) if old != cid => ops.push((
                RepoOp {
                    rev: rev.to_owned(),
                    collection: collection.clone(),
                    rkey: rkey.clone(),
                    cid: Some(cid.clone()),
                    prev: Some(old.clone()),
                },
                Some(value.clone()),
            )),
            Some(_) => {}
        }
    }
    for ((collection, rkey), (old, _)) in &previous {
        if !current.contains_key(&(collection.clone(), rkey.clone())) {
            ops.push((
                RepoOp {
                    rev: rev.to_owned(),
                    collection: collection.clone(),
                    rkey: rkey.clone(),
                    cid: None,
                    prev: Some(old.clone()),
                },
                None,
            ));
        }
    }
    ops.sort_by(|a, b| (&a.0.collection, &a.0.rkey).cmp(&(&b.0.collection, &b.0.rkey)));
    ops
}

/// Answer an `Accept-Signature` commit MAC request as a host does.
fn mac_headers(mock: &Mock, headers: &HeaderMap, commit: &Commit) -> HeaderMap {
    let mut out = HeaderMap::new();
    let accept = headers
        .get("accept-signature")
        .and_then(|value| value.to_str().ok());
    let Some(request) = parse_mac_request(accept, MacProfile::Commit).expect("a MAC request")
    else {
        return out;
    };
    let kem = mock.0.lock().unwrap().host_kem.clone();
    let secret = decapsulate(&kem, &request.key_share).expect("the shared secret");
    let mac = commit_mac_headers(commit, &request, &secret).expect("MAC headers");
    out.insert(mac.covered_name, mac.covered.parse().unwrap());
    out.insert("signature-input", mac.signature_input.parse().unwrap());
    out.insert("signature", mac.signature.parse().unwrap());
    out
}

// --- the worker under test ------------------------------------------------

fn worker(
    sign_in: Arc<SignIn>,
    mock: &Mock,
    base: Url,
    accounts: &std::path::Path,
    parallel: usize,
) -> (
    Worker,
    tokio::sync::mpsc::UnboundedReceiver<Event>,
    BodyRequests,
) {
    let mut settings = Settings::new(DID, base, mock.author_kem(), accounts);
    settings.max_parallel = parallel;
    settings.poll_interval = Duration::from_secs(1);
    let (events, received) = tokio::sync::mpsc::unbounded_channel();
    let worker = Worker::open(sign_in, settings, events).expect("open the worker");
    let requests = worker.body_requests();
    (worker, received, requests)
}

fn pds_saw_space(pds: &Pds) -> bool {
    let space = comail::mailbox_space(DID);
    pds.0
        .lock()
        .unwrap()
        .iter()
        .any(|query| query.get("space") == Some(&space))
}

// --- tests ----------------------------------------------------------------

#[tokio::test]
async fn first_run_recovers_then_new_ops_are_incremental() {
    with_timeout(async {
        let harness = start_server().await;
        let (pds_url, pds) = start_pds().await;
        let (sign_in, _record, _clock, _storage) = signed_in(&harness, &pds_url).await;

        let fixture = fixture();
        let mock = Mock::new(&fixture);
        let base = start_mock(mock.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let (mut worker, mut events, _requests) = worker(sign_in, &mock, base, dir.path(), 1);

        let first = worker.sync().await.expect("the first sync");
        assert!(first.full, "{first:?}");
        assert_eq!(first.rev, START_REV);
        assert_eq!(first.counts.records as usize, fixture.entries.len());
        assert_eq!(first.counts.folders, 7);
        assert_eq!(first.counts.messages, 3);
        let first_counts = worker.counts().unwrap();
        assert_eq!(first_counts.blobs, 3);
        assert_eq!(first_counts.queued, 0);
        assert_eq!(mock.state().repo_calls, 1);
        assert_eq!(mock.state().ops_calls, 0);
        while events.try_recv().is_ok() {}

        // The delegation token was asked for with a query string and the
        // server accepted the DPoP proof over it (RFC 9449's htu has no query).
        assert!(pds_saw_space(&pds));

        let mut next = fixture.entries.clone();
        let raw = raw(3);
        let at = "2026-12-05T10:00:00Z";
        let batch =
            comail::intent::store_inbound(DID, &raw, comail::BlobRef::for_message(&raw), at)
                .unwrap();
        merge(&mut next, &batch);
        let blob = comail::BlobRef::for_message(&raw).link.cid;
        mock.add_blob(&blob, &raw);
        mock.advance(next, NEXT_REV);

        let second = worker.sync().await.expect("the second sync");
        assert!(!second.full, "{second:?}");
        assert_eq!(second.rev, NEXT_REV);
        assert_eq!(second.counts.messages, 4);
        assert_eq!(worker.counts().unwrap().blobs, 4);
        assert_eq!(mock.state().repo_calls, 1, "no second snapshot");
        assert_eq!(mock.state().ops_calls, 1);

        // The event channel saw the sync and the last body.
        let mut saw_synced = false;
        let mut saw_body = false;
        while let Ok(event) = events.try_recv() {
            match event {
                Event::Synced { rev, full, .. } => {
                    saw_synced = true;
                    assert_eq!(rev, NEXT_REV);
                    assert!(!full);
                }
                Event::BodyArrived { .. } => saw_body = true,
                _ => {}
            }
        }
        assert!(saw_synced);
        assert!(saw_body);
    })
    .await;
}

#[tokio::test]
async fn a_mismatched_head_falls_back_to_full_recovery() {
    with_timeout(async {
        let harness = start_server().await;
        let (pds_url, _pds) = start_pds().await;
        let (sign_in, _record, _clock, _storage) = signed_in(&harness, &pds_url).await;

        let fixture = fixture();
        let mock = Mock::new(&fixture);
        let base = start_mock(mock.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let (mut worker, _events, _requests) = worker(sign_in, &mock, base, dir.path(), 1);

        worker.sync().await.expect("the first sync");

        let mailbox = Mailbox::reduce(DID, fixture.entries.clone());
        let mut next = fixture.entries.clone();
        let change = comail::intent::change(
            DID,
            &mailbox.messages[&fixture.messages[0].0],
            "move-first",
            &comail::Change::move_to(fixture.archive.clone()),
            "2026-12-05T10:00:00Z",
            "snapshot",
        )
        .unwrap();
        merge(&mut next, &change);
        mock.advance(next, NEXT_REV);
        // The page's commit MAC is valid but its set hash is not what the ops
        // fold to, so incremental sync must abandon and recover.
        mock.set(|state| state.bad_head = true);

        let second = worker.sync().await.expect("recovery after the bad head");
        assert!(second.full, "{second:?}");
        assert_eq!(second.rev, NEXT_REV);
        assert_eq!(mock.state().repo_calls, 2, "a second snapshot");
        assert_eq!(mock.state().ops_calls, 1);
        assert_eq!(
            worker.cache().messages_in(&fixture.archive).unwrap().len(),
            2,
            "the move is in the recovered store"
        );
        assert_eq!(worker.counts().unwrap().messages, 3);
    })
    .await;
}

#[tokio::test]
async fn a_503_keeps_the_store_and_the_next_sync_retries() {
    with_timeout(async {
        let harness = start_server().await;
        let (pds_url, _pds) = start_pds().await;
        let (sign_in, _record, _clock, _storage) = signed_in(&harness, &pds_url).await;

        let fixture = fixture();
        let mock = Mock::new(&fixture);
        let base = start_mock(mock.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let (mut worker, _events, _requests) = worker(sign_in, &mock, base, dir.path(), 1);

        worker.sync().await.expect("the first sync");
        let before = worker.counts().unwrap();
        let cursor = worker.cache().cursor().unwrap().unwrap().rev;

        let mut next = fixture.entries.clone();
        let raw = raw(3);
        let batch = comail::intent::store_inbound(
            DID,
            &raw,
            comail::BlobRef::for_message(&raw),
            "2026-12-05T10:00:00Z",
        )
        .unwrap();
        merge(&mut next, &batch);
        mock.add_blob(&comail::BlobRef::for_message(&raw).link.cid, &raw);
        mock.advance(next, NEXT_REV);
        mock.set(|state| state.fail_status = Some(503));

        let failure = worker
            .sync()
            .await
            .expect_err("a 503 is a transport failure");
        assert!(matches!(failure, Failure::Transport(_)), "{failure:?}");
        assert_eq!(worker.counts().unwrap(), before, "the store is unchanged");
        assert_eq!(
            worker.cache().cursor().unwrap().unwrap().rev,
            cursor,
            "the cursor is unchanged"
        );

        mock.set(|state| state.fail_status = None);
        let after = worker.sync().await.expect("the retry");
        assert!(!after.full, "{after:?}");
        assert_eq!(after.rev, NEXT_REV);
        assert_eq!(after.counts.messages, 4);
        assert_eq!(mock.state().repo_calls, 1, "still one snapshot");
        assert_eq!(mock.state().ops_calls, 2, "one failed, one succeeded");
    })
    .await;
}

#[tokio::test]
async fn bodies_download_in_queue_order_and_a_request_jumps_it() {
    with_timeout(async {
        let harness = start_server().await;
        let (pds_url, _pds) = start_pds().await;
        let (sign_in, _record, _clock, _storage) = signed_in(&harness, &pds_url).await;

        let fixture = fixture();
        let mock = Mock::new(&fixture);
        let base = start_mock(mock.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let (mut worker, _events, requests) = worker(sign_in, &mock, base, dir.path(), 1);

        worker.sync_records().await.expect("sync only");
        // The Archive body is last in the queue; asking for it (the message
        // being opened) must put it first.
        requests.request(&fixture.messages[2].1);
        let stored = worker.download_bodies().await.expect("bodies");
        assert_eq!(stored, 3);
        assert_eq!(worker.counts().unwrap().blobs, 3);
        assert_eq!(worker.counts().unwrap().queued, 0);

        let order = mock.state().blob_requests.clone();
        assert_eq!(order.len(), 3, "{order:?}");
        assert_eq!(order[0], fixture.messages[2].1, "the requested body first");
        assert_eq!(order[1], fixture.messages[1].1, "then Inbox newest");
        assert_eq!(order[2], fixture.messages[0].1, "then Inbox older");
    })
    .await;
}

#[tokio::test]
async fn sign_in_again_reaches_the_caller() {
    with_timeout(async {
        let harness = start_server().await;
        let (pds_url, _pds) = start_pds().await;
        let (sign_in, record, clock, _storage) = signed_in(&harness, &pds_url).await;

        let fixture = fixture();
        let mock = Mock::new(&fixture);
        let base = start_mock(mock.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let (mut worker, mut events, _requests) = worker(sign_in, &mock, base, dir.path(), 1);

        // The server ends the grant, and the access token then lapses.
        let reply = reqwest::Client::new()
            .post(format!("{}/oauth/revoke", harness.issuer))
            .form(&[("token", record.refresh_token.as_str())])
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 200);
        clock.advance(ACCESS_LIFETIME + 1);

        let failure = worker.sync().await.expect_err("the session is over");
        assert!(matches!(failure, Failure::SignInAgain), "{failure:?}");
        assert_eq!(worker.counts().unwrap().records, 0);
        assert!(worker.cache().cursor().unwrap().is_none());

        let mut saw_sign_in = false;
        while let Ok(event) = events.try_recv() {
            if matches!(event, Event::SignInNeeded) {
                saw_sign_in = true;
            }
        }
        assert!(saw_sign_in, "the caller heard SignInNeeded");
    })
    .await;
}
