//! The worker with a session on a fake PDS and a mock space host that serves
//! a synthetic comail repo. Every network test has a timeout.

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
use serde_json::{Value, json};
use signin::{
    InstallRecord, ManualClock, MemoryStorage, Notice, Notices, Session as SignInRecord, SignIn,
    Storage, Vault,
};
use url::Url;

const DID: &str = "did:plc:mailtest1234567890abcdef";
const ACCOUNT: &str = "default";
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

// --- a fake PDS that issues delegation tokens and accepts writes ----------

#[derive(Clone)]
struct Pds {
    queries: Arc<Mutex<Vec<BTreeMap<String, String>>>>,
    mock: Mock,
}

async fn start_pds(mock: Mock) -> (Url, Pds) {
    let pds = Pds {
        queries: Arc::new(Mutex::new(Vec::new())),
        mock,
    };
    let app = Router::new()
        .route(
            "/xrpc/com.atproto.space.getDelegationToken",
            get(pds_delegation),
        )
        .route(
            "/xrpc/com.atproto.space.applyWrites",
            post(pds_apply_writes),
        )
        .route(
            "/xrpc/com.atproto.server.getSession",
            get(|| async { Json(json!({})) }),
        )
        .route("/xrpc/com.atproto.repo.uploadBlob", post(pds_upload))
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
    pds.queries.lock().unwrap().push(query);
    Json(json!({ "token": "delegation-token" })).into_response()
}

/// `uploadBlob` as the PDS does it: the bytes, kept under their CID.
async fn pds_upload(State(pds): State<Pds>, body: Bytes) -> Response {
    let blob = comail::BlobRef::for_message(&body);
    pds.mock.add_blob(&blob.link.cid, &body);
    pds.mock.set(|state| state.uploads += 1);
    Json(json!({ "blob": blob })).into_response()
}

/// `applyWrites` as the PDS does it: one atomic batch of creates, appended to
/// the repo the space host serves.
async fn pds_apply_writes(State(pds): State<Pds>, body: Bytes) -> Response {
    let input: Value = match serde_json::from_slice(&body) {
        Ok(input) => input,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "InvalidRequest" })),
            )
                .into_response();
        }
    };
    if pds.mock.take_bare_refusal() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    if std::mem::take(&mut pds.mock.0.lock().unwrap().scope_missing) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "ScopeMissingError",
                "message": "Missing required scope \"space:email.atmos.mailbox\""
            })),
        )
            .into_response();
    }
    match pds.mock.apply_batch(&input) {
        Ok(()) => {
            if pds.mock.take_drop_response() {
                // The batch landed, but the client never hears it.
                panic!("the mock drops the applyWrites response");
            }
            Json(json!({})).into_response()
        }
        Err(status) => (
            StatusCode::from_u16(status).unwrap(),
            Json(json!({ "error": "InvalidRequest", "message": "the batch was refused" })),
        )
            .into_response(),
    }
}

// --- a session on the fake PDS --------------------------------------------

/// A signed-in client whose session points at the fake PDS, as a sign-in
/// leaves it. The PDS checks no token: what is under test is the worker.
fn signed_in(
    pds: &Url,
) -> (
    Arc<SignIn>,
    SignInRecord,
    Arc<ManualClock>,
    Arc<MemoryStorage>,
) {
    let session = SignInRecord {
        did: DID.into(),
        pds: pds.as_str().trim_end_matches('/').to_owned(),
        issuer: "https://pds.example".into(),
        dpop_key: generate_key(KeyType::P256Private).unwrap().to_string(),
        access_token: "pds-access-token".into(),
        access_expires_at: START + 3600,
        refresh_token: "pds-refresh-token".into(),
    };
    let mut vault = Vault {
        install: Some(InstallRecord {
            domain: "narwhal.at".into(),
            key: generate_key(KeyType::P256Private).unwrap().to_string(),
            hostname: Some("client-abcdabcdabcd.narwhal.at".into()),
        }),
        ..Vault::default()
    };
    vault.accounts.insert(ACCOUNT.into(), session.clone());
    let storage = Arc::new(MemoryStorage::new());
    storage.save(&vault).unwrap();
    let clock = Arc::new(ManualClock::new(START));
    let client = Arc::new(
        SignIn::new("narwhal.at", storage.clone())
            .unwrap()
            .with_clock(clock.clone())
            .with_http_client(reqwest::Client::new()),
    );
    let signed = client.restore(ACCOUNT).unwrap().expect("a stored sign-in");
    assert_eq!(signed.did, DID);
    (client, session, clock, storage)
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
    /// How many `applyWrites` batches this repo accepted.
    writes_calls: usize,
    uploads: usize,
    /// Answer the next `applyWrites` with this status, without applying it.
    apply_status: Option<u16>,
    /// Answer the next `applyWrites` calls with a bare 400 (no body, as a
    /// proxy in front of the PDS does), this many times.
    bare_refusals: u32,
    /// Answer the next applyWrites with 403 `ScopeMissingError`.
    scope_missing: bool,
    /// Drop the connection after the next batch lands.
    drop_response: bool,
    /// Before the next batch lands, another writer's move of the same message
    /// to this folder, at the same height with a higher operation id.
    overwrite_next: Option<String>,
    fail_status: Option<u16>,
    bad_head: bool,
    /// Serve a snapshot whose commit MAC is valid but whose fold is not the
    /// records': it does not verify.
    bad_snapshot: bool,
    /// Answer `authorizeSpaceSync` with `SpaceDeleted`; reads with a
    /// credential already issued keep working.
    space_deleted: bool,
    /// The webhook of each `authorizeSpaceSync`, as (endpoint, token).
    notifies: Vec<Option<(String, String)>>,
    /// Refuse an `authorizeSpaceSync` with a webhook (the host couldn't
    /// confirm it).
    refuse_notify: bool,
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
            writes_calls: 0,
            uploads: 0,
            apply_status: None,
            bare_refusals: 0,
            scope_missing: false,
            drop_response: false,
            overwrite_next: None,
            fail_status: None,
            bad_head: false,
            bad_snapshot: false,
            space_deleted: false,
            notifies: Vec::new(),
            refuse_notify: false,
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

    fn take_bare_refusal(&self) -> bool {
        let mut state = self.0.lock().unwrap();
        let bare = state.bare_refusals > 0;
        state.bare_refusals = state.bare_refusals.saturating_sub(1);
        bare
    }

    fn take_drop_response(&self) -> bool {
        let mut state = self.0.lock().unwrap();
        std::mem::take(&mut state.drop_response)
    }

    /// Apply one `applyWrites` batch to the repo. Returns the status to answer
    /// with when the batch is refused.
    fn apply_batch(&self, input: &Value) -> Result<(), u16> {
        let mut state = self.0.lock().unwrap();
        if let Some(status) = state.apply_status {
            return Err(status);
        }
        state.writes_calls += 1;
        let mut entries = state.entries.clone();

        // Our batch, decoded.
        let writes: Vec<(String, ComailRecord)> = input["writes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|write| {
                let collection = write["collection"].as_str().unwrap_or_default();
                let rkey = write["rkey"].as_str().unwrap_or_default().to_owned();
                let record = ComailRecord::decode(collection, &write["value"])
                    .expect("the batch holds records");
                (rkey, record)
            })
            .collect();
        let ours = writes.iter().find_map(|(_, record)| match record {
            ComailRecord::MessageRevision(revision) => Some(revision),
            _ => None,
        });

        // A concurrent writer's revision of the same message, at the same
        // height, carrying a field ours also carries but agreeing on nothing
        // else: with a higher operation id it wins the field.
        if let Some(folder_id) = state.overwrite_next.take() {
            let ours = ours.expect("a change batch holds a revision");
            let mailbox = Mailbox::reduce(DID, entries.clone());
            let foreign_id = format!("foreign-{}", ours.operation_id);
            let foreign = comail::intent::change(
                DID,
                &mailbox.messages[&ours.logical_message_id],
                &foreign_id,
                &comail::Change::move_to(folder_id),
                "2026-12-12T13:00:00Z",
                "snapshot",
            )
            .expect("the foreign change builds");
            merge(&mut entries, &foreign);
        }

        for (rkey, record) in writes {
            merge(
                &mut entries,
                &Batch {
                    writes: vec![(rkey, record)],
                },
            );
        }

        let rev = tid(state.writes_calls);
        state.previous = std::mem::take(&mut state.entries);
        state.previous_rev = std::mem::replace(&mut state.rev, rev);
        state.entries = entries;
        Ok(())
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

async fn authorize(State(mock): State<Mock>, Json(body): Json<Value>) -> Response {
    let notify = body.get("notify").map(|notify| {
        (
            notify["endpoint"].as_str().unwrap_or_default().to_owned(),
            notify["token"].as_str().unwrap_or_default().to_owned(),
        )
    });
    let refuse = notify.is_some() && mock.state().refuse_notify;
    mock.set(|state| state.notifies.push(notify));
    if refuse {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "InvalidRequest", "message": "the endpoint didn't confirm" })),
        )
            .into_response();
    }
    if mock.state().space_deleted {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "SpaceDeleted", "message": "the space was deleted" })),
        )
            .into_response();
    }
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
        let commit = commit_for(&state.entries, &state.rev, state.bad_snapshot);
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
    pds.queries
        .lock()
        .unwrap()
        .iter()
        .any(|query| query.get("space") == Some(&space))
}

// --- tests ----------------------------------------------------------------

#[tokio::test]
async fn first_run_recovers_then_new_ops_are_incremental() {
    with_timeout(async {
        let fixture = fixture();
        let mock = Mock::new(&fixture);
        let (pds_url, pds) = start_pds(mock.clone()).await;
        let (sign_in, _record, _clock, _storage) = signed_in(&pds_url);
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
        let fixture = fixture();
        let mock = Mock::new(&fixture);
        let (pds_url, _pds) = start_pds(mock.clone()).await;
        let (sign_in, _record, _clock, _storage) = signed_in(&pds_url);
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
        let fixture = fixture();
        let mock = Mock::new(&fixture);
        let (pds_url, _pds) = start_pds(mock.clone()).await;
        let (sign_in, _record, _clock, _storage) = signed_in(&pds_url);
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
        let fixture = fixture();
        let mock = Mock::new(&fixture);
        let (pds_url, _pds) = start_pds(mock.clone()).await;
        let (sign_in, _record, _clock, _storage) = signed_in(&pds_url);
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
        let fixture = fixture();
        let mock = Mock::new(&fixture);
        let (pds_url, _pds) = start_pds(mock.clone()).await;
        let (sign_in, _record, _clock, storage) = signed_in(&pds_url);
        let base = start_mock(mock.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let (mut worker, mut events, _requests) = worker(sign_in, &mock, base, dir.path(), 1);

        // The session is gone before the worker first needs it (the keyring
        // was cleared, or the session was revoked and forgotten).
        storage.save(&Vault::default()).unwrap();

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

// --- writing: optimistic intents, push, confirmation ----------------------

struct Live {
    fixture: Fixture,
    mock: Mock,
    worker: Worker,
    events: tokio::sync::mpsc::UnboundedReceiver<Event>,
    _dir: tempfile::TempDir,
}

async fn live() -> Live {
    let fixture = fixture();
    let mock = Mock::new(&fixture);
    let (pds_url, _pds) = start_pds(mock.clone()).await;
    let (sign_in, _record, _clock, _storage) = signed_in(&pds_url);
    let base = start_mock(mock.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let (worker, events, _requests) = worker(sign_in, &mock, base, dir.path(), 1);
    Live {
        fixture,
        mock,
        worker,
        events,
        _dir: dir,
    }
}

fn listed(worker: &Worker, folder_id: &str, logical_id: &str) -> bool {
    worker
        .cache()
        .messages_in(folder_id)
        .unwrap()
        .iter()
        .any(|message| message.logical_id == logical_id)
}

fn drain(events: &mut tokio::sync::mpsc::UnboundedReceiver<Event>) -> Vec<Event> {
    let mut seen = Vec::new();
    while let Ok(event) = events.try_recv() {
        seen.push(event);
    }
    seen
}

/// A valid TID for a rev, distinct and increasing per `n`.
fn tid(n: usize) -> String {
    const ALPHABET: &[u8] = b"234567abcdefghijklmnopqrstuvwxyz";
    let n = n.max(1);
    format!(
        "3mwcj3b6vak{}{}",
        ALPHABET[(n / 32) % 32] as char,
        ALPHABET[n % 32] as char
    )
}

fn inbox() -> String {
    comail::ids::standard_folder_id(DID, Role::Inbox)
}

fn trash() -> String {
    comail::ids::standard_folder_id(DID, Role::Trash)
}

fn archive() -> String {
    comail::ids::standard_folder_id(DID, Role::Archive)
}

#[tokio::test]
async fn sync_start_and_pending_events_are_emitted() {
    with_timeout(async {
        let mut live = live().await;
        live.worker.sync_records().await.expect("the first sync");
        let events = drain(&mut live.events);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Event::SyncStarted)),
            "{events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Event::Synced { .. })),
            "{events:?}"
        );

        let logical = live.fixture.messages[0].0.clone();
        live.worker
            .submit(&logical, &comail::Change::move_to(trash()))
            .expect("submit");
        let events = drain(&mut live.events);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Event::PendingChanged { pending: 1 })),
            "{events:?}"
        );

        live.worker.push_pending().await.expect("push");
        let events = drain(&mut live.events);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Event::PendingChanged { pending: 0 })),
            "{events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Event::WriteConfirmed { .. })),
            "{events:?}"
        );
    })
    .await;
}

#[tokio::test]
async fn run_emits_sync_started_and_transport_failure() {
    with_timeout(async {
        use std::time::Instant;
        let fixture = fixture();
        let mock = Mock::new(&fixture);
        let (pds_url, _pds) = start_pds(mock.clone()).await;
        let (sign_in, _record, _clock, _storage) = signed_in(&pds_url);
        let base = start_mock(mock.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let (worker, mut events, _requests) =
            worker(Arc::clone(&sign_in), &mock, base, dir.path(), 1);
        mock.set(|state| state.fail_status = Some(503));
        let (notify, notices) = Notices::manual();
        notify.send(Ok(Notice::Connected)).unwrap();
        let task = tokio::spawn(worker.run(notices));

        let mut saw_started = false;
        let mut saw_failed = false;
        let deadline = Instant::now() + Duration::from_secs(20);
        while !(saw_started && saw_failed) {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "the run events arrived in time");
            let event = tokio::time::timeout(left, events.recv())
                .await
                .expect("the run events arrived in time")
                .expect("the event channel stayed open");
            match event {
                // No relay here, so never Live.
                Event::Connected => panic!("live without a webhook"),
                Event::SyncStarted => saw_started = true,
                Event::TransportFailed { reason, retry_in } => {
                    assert!(!reason.is_empty());
                    assert!(retry_in > Duration::ZERO);
                    saw_failed = true;
                }
                _ => {}
            }
        }
        task.abort();
    })
    .await;
}

#[tokio::test]
async fn the_webhook_is_registered_renewed_and_dropped_when_refused() {
    with_timeout(async {
        use std::time::Instant;
        const ENDPOINT: &str = "https://client-abcdabcdabcd.narwhal.at";
        let fixture = fixture();
        let mock = Mock::new(&fixture);
        let (pds_url, _pds) = start_pds(mock.clone()).await;
        let (sign_in, _record, _clock, _storage) = signed_in(&pds_url);
        let base = start_mock(mock.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let (worker, mut events, _requests) =
            worker(Arc::clone(&sign_in), &mock, base, dir.path(), 1);
        let (notify, notices) = Notices::manual_relay(ENDPOINT);
        let task = tokio::spawn(worker.run(notices));
        let space = comail::mailbox_space(DID);

        let mut synced = 0;
        let mut live = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        while synced < 2 {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "the syncs came in time");
            let event = tokio::time::timeout(left, events.recv())
                .await
                .expect("the syncs came in time")
                .expect("the event channel stayed open");
            match event {
                Event::Connected => live.push(true),
                Event::Disconnected => live.push(false),
                _ => {}
            }
            if let Event::Synced { .. } = event {
                synced += 1;
                if synced == 1 {
                    // The first authorize carried the webhook. Then the host
                    // drops it and won't take it back: the worker registers
                    // again, and syncs without one when that's refused.
                    let notifies = mock.state().notifies.clone();
                    assert_eq!(notifies.len(), 1);
                    let (endpoint, token) = notifies[0].clone().expect("a webhook");
                    assert_eq!(endpoint, ENDPOINT);
                    assert!(token.len() >= 32);
                    mock.set(|state| state.refuse_notify = true);
                    notify
                        .send(Ok(Notice::RegistrationExpired {
                            space: space.clone(),
                        }))
                        .unwrap();
                }
            }
        }
        let notifies = mock.state().notifies.clone();
        assert_eq!(notifies.len(), 3, "{notifies:?}");
        assert_eq!(notifies[1], notifies[0], "the same token again");
        assert_eq!(notifies[2], None, "then without the webhook");
        assert_eq!(
            live,
            [true, false],
            "live with the webhook, polling without"
        );
        task.abort();
    })
    .await;
}

#[tokio::test]
async fn notices_with_the_same_revision_sync_once() {
    with_timeout(async {
        let fixture = fixture();
        let mock = Mock::new(&fixture);
        let (pds_url, _pds) = start_pds(mock.clone()).await;
        let (sign_in, _record, _clock, _storage) = signed_in(&pds_url);
        let base = start_mock(mock.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let (worker, mut events, _requests) =
            worker(Arc::clone(&sign_in), &mock, base, dir.path(), 1);
        let (notify, notices) = Notices::manual();
        let space = comail::mailbox_space(DID);
        // One notice per record written, as the host sends them: same
        // revision, which sorts after any commit revision.
        let notice = |rev: &str| {
            Ok(Notice::Space {
                space: space.clone(),
                rev: rev.to_owned(),
            })
        };
        for _ in 0..3 {
            notify.send(notice("zzzzzzzzzzzz2")).unwrap();
        }
        let task = tokio::spawn(worker.run(notices));

        // Startup, then one for the three notices.
        let mut started = 0;
        let settled = async {
            loop {
                match events.recv().await.expect("the event channel stayed open") {
                    Event::SyncStarted => started += 1,
                    Event::Synced { .. } if started == 2 => break,
                    _ => {}
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(20), settled)
            .await
            .expect("the syncs came in time");
        let quiet = tokio::time::timeout(Duration::from_millis(500), async {
            loop {
                if let Event::SyncStarted = events.recv().await.unwrap() {
                    return;
                }
            }
        })
        .await;
        assert!(quiet.is_err(), "a repeated revision started another sync");

        // A later revision syncs again.
        notify.send(notice("zzzzzzzzzzzz3")).unwrap();
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if let Event::SyncStarted = events.recv().await.unwrap() {
                    return;
                }
            }
        })
        .await
        .expect("a newer revision synced");
        task.abort();
    })
    .await;
}

#[tokio::test]
async fn a_space_deleted_notice_is_confirmed_with_authorize_and_stops_the_worker() {
    with_timeout(async {
        use std::time::Instant;
        let fixture = fixture();
        let mock = Mock::new(&fixture);
        let (pds_url, _pds) = start_pds(mock.clone()).await;
        let (sign_in, _record, _clock, _storage) = signed_in(&pds_url);
        let base = start_mock(mock.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let (worker, mut events, _requests) =
            worker(Arc::clone(&sign_in), &mock, base, dir.path(), 1);
        let (notify, notices) = Notices::manual();
        let task = tokio::spawn(worker.run(notices));

        let space = comail::mailbox_space(DID);
        let mut synced = false;
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "the events arrived in time");
            let event = tokio::time::timeout(left, events.recv())
                .await
                .expect("the events arrived in time")
                .expect("the event channel stayed open");
            match event {
                // Polls keep reading with the credential already issued:
                // only the notice makes the worker ask authorizeSpaceSync.
                Event::Synced { .. } if !synced => {
                    synced = true;
                    mock.set(|state| state.space_deleted = true);
                    notify
                        .send(Ok(Notice::SpaceDeleted {
                            space: space.clone(),
                        }))
                        .unwrap();
                }
                Event::MailboxUnavailable { kind } => {
                    assert!(synced, "the mailbox was there at first");
                    assert_eq!(kind, "space-deleted");
                    break;
                }
                _ => {}
            }
        }
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("the worker stops")
            .unwrap();
    })
    .await;
}

#[tokio::test]
async fn move_to_trash_is_shown_at_once_and_confirmed_by_the_claim() {
    with_timeout(async {
        let mut live = live().await;
        live.worker.sync_records().await.expect("the first sync");
        let logical = live.fixture.messages[0].0.clone();
        let trash = trash();

        let operation = live
            .worker
            .submit(&logical, &comail::Change::move_to(trash.clone()))
            .expect("submit");
        // Optimistic: shown in Trash before any network.
        assert_eq!(live.worker.counts().unwrap().pending, 1);
        assert!(listed(&live.worker, &trash, &logical));
        assert!(!listed(&live.worker, &inbox(), &logical));
        assert_eq!(live.mock.state().writes_calls, 0, "no write yet");

        live.worker.push_pending().await.expect("push");
        assert_eq!(live.worker.counts().unwrap().pending, 0);
        assert_eq!(live.mock.state().writes_calls, 1);
        let confirmed = live.worker.cache().confirmed_state(&logical).unwrap().unwrap();
        assert_eq!(confirmed.mailbox_ids, vec![trash.clone()]);
        assert!(listed(&live.worker, &trash, &logical));
        assert!(!listed(&live.worker, &inbox(), &logical));

        let events = drain(&mut live.events);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Event::WriteConfirmed { operation_id } if *operation_id == operation)),
            "{events:?}"
        );
        assert!(events.iter().any(|event| matches!(event, Event::Changed)), "{events:?}");
    })
    .await;
}

#[tokio::test]
async fn mark_read_star_and_delete_land_the_same_way() {
    with_timeout(async {
        let mut live = live().await;
        live.worker.sync_records().await.expect("the first sync");
        let logical = live.fixture.messages[0].0.clone();

        // Read.
        live.worker
            .submit(&logical, &comail::Change::keyword("$seen", true))
            .expect("submit read");
        assert!(
            live.worker
                .cache()
                .message(&logical)
                .unwrap()
                .unwrap()
                .keywords
                .contains(&"$seen".to_owned()),
            "the view shows it read at once"
        );
        live.worker.push_pending().await.expect("push read");
        assert_eq!(live.worker.counts().unwrap().pending, 0);
        assert!(
            live.worker
                .cache()
                .confirmed_state(&logical)
                .unwrap()
                .unwrap()
                .keywords
                .contains(&"$seen".to_owned())
        );

        // Star.
        live.worker
            .submit(&logical, &comail::Change::keyword("$flagged", true))
            .expect("submit star");
        live.worker.push_pending().await.expect("push star");
        assert_eq!(live.worker.counts().unwrap().pending, 0);
        let confirmed = live
            .worker
            .cache()
            .confirmed_state(&logical)
            .unwrap()
            .unwrap();
        assert!(confirmed.keywords.contains(&"$seen".to_owned()));
        assert!(confirmed.keywords.contains(&"$flagged".to_owned()));

        // Delete: a tombstone.
        live.worker
            .submit(&logical, &comail::Change::delete())
            .expect("submit delete");
        assert!(!live.worker.cache().message(&logical).unwrap().unwrap().live);
        live.worker.push_pending().await.expect("push delete");
        assert_eq!(live.worker.counts().unwrap().pending, 0);
        assert!(
            live.worker
                .cache()
                .confirmed_state(&logical)
                .unwrap()
                .unwrap()
                .tombstone
        );
        assert!(!live.worker.cache().message(&logical).unwrap().unwrap().live);
        assert_eq!(live.mock.state().writes_calls, 3);
    })
    .await;
}

#[tokio::test]
async fn a_foreign_revision_is_rebased_and_the_write_builds_on_the_new_heads() {
    with_timeout(async {
        let mut live = live().await;
        live.worker.sync_records().await.expect("the first sync");
        let logical = live.fixture.messages[0].0.clone();
        let inbox = inbox().clone();

        // Ours: mark it read.
        live.worker
            .submit(&logical, &comail::Change::keyword("$seen", true))
            .expect("submit");

        // Another writer moves it to the Archive before our push.
        let state = live
            .worker
            .cache()
            .confirmed_state(&logical)
            .unwrap()
            .unwrap();
        let foreign = comail::intent::change(
            DID,
            &state,
            "foreign-move",
            &comail::Change::move_to(archive()),
            "2026-12-12T12:00:00Z",
            "snapshot",
        )
        .unwrap();
        let foreign_rkeys: Vec<String> = foreign
            .writes
            .iter()
            .map(|(rkey, _)| rkey.clone())
            .collect();
        let mut next = live.fixture.entries.clone();
        merge(&mut next, &foreign);
        live.mock.advance(next, &tid(1));

        live.worker.push_pending().await.expect("push");
        assert_eq!(live.worker.counts().unwrap().pending, 0);

        // The view is Archive + read, and the write named the foreign
        // revision as its parent.
        let confirmed = live
            .worker
            .cache()
            .confirmed_state(&logical)
            .unwrap()
            .unwrap();
        assert_eq!(confirmed.mailbox_ids, vec![archive()]);
        assert!(confirmed.keywords.contains(&"$seen".to_owned()));
        assert!(listed(&live.worker, &archive(), &logical));
        assert!(!listed(&live.worker, &inbox, &logical));

        let state = live.mock.state();
        let ours = state
            .entries
            .iter()
            .find_map(|entry| match &entry.record {
                ComailRecord::MessageRevision(revision)
                    if revision.logical_message_id == logical
                        && revision.operation_id != "initial"
                        && revision.operation_id != "foreign-move" =>
                {
                    Some(revision.clone())
                }
                _ => None,
            })
            .expect("our revision landed");
        assert!(
            ours.parents
                .iter()
                .any(|parent| foreign_rkeys.contains(parent)),
            "our write builds on the foreign head: {:?}",
            ours.parents
        );
    })
    .await;
}

#[tokio::test]
async fn an_overwritten_move_gets_exactly_one_correction() {
    with_timeout(async {
        let mut live = live().await;
        live.worker.sync_records().await.expect("the first sync");
        let logical = live.fixture.messages[0].0.clone();
        let trash = trash();
        let operation = live
            .worker
            .submit(&logical, &comail::Change::move_to(trash.clone()))
            .expect("submit");

        // A concurrent writer's move to the Archive lands at the same height
        // with a higher operation id, so it overwrites ours.
        live.mock.set(|state| state.overwrite_next = Some(archive()));

        live.worker.push_pending().await.expect("push");
        assert_eq!(live.worker.counts().unwrap().pending, 0);
        assert_eq!(
            live.mock.state().writes_calls,
            2,
            "the write, then exactly one correction"
        );
        let confirmed = live.worker.cache().confirmed_state(&logical).unwrap().unwrap();
        assert_eq!(confirmed.mailbox_ids, vec![trash.clone()]);
        assert!(listed(&live.worker, &trash, &logical));

        let events = drain(&mut live.events);
        assert!(
            events.iter().any(
                |event| matches!(event, Event::WriteCorrected { operation_id } if *operation_id == operation)
            ),
            "{events:?}"
        );
    })
    .await;
}

#[tokio::test]
async fn a_lost_write_response_is_found_by_its_claim() {
    with_timeout(async {
        let mut live = live().await;
        live.worker.sync_records().await.expect("the first sync");
        let logical = live.fixture.messages[0].0.clone();
        let trash = trash();

        live.worker
            .submit(&logical, &comail::Change::move_to(trash.clone()))
            .expect("submit");
        live.mock.set(|state| state.drop_response = true);

        let failure = live
            .worker
            .push_pending()
            .await
            .expect_err("the response was lost");
        assert!(matches!(failure, Failure::Transport(_)), "{failure:?}");
        assert_eq!(live.worker.counts().unwrap().pending, 1, "still queued");
        assert_eq!(live.mock.state().writes_calls, 1, "the batch landed");

        // The retry catches up, finds the claim, and writes nothing more.
        live.worker.push_pending().await.expect("the retry");
        assert_eq!(live.worker.counts().unwrap().pending, 0);
        assert_eq!(live.mock.state().writes_calls, 1, "no second write");
        assert!(listed(&live.worker, &trash, &logical));
        assert_eq!(
            live.worker
                .cache()
                .confirmed_state(&logical)
                .unwrap()
                .unwrap()
                .mailbox_ids,
            vec![trash]
        );
    })
    .await;
}

#[tokio::test]
async fn a_named_400_drops_the_intent_at_once_with_a_fault() {
    with_timeout(async {
        let mut live = live().await;
        live.worker.sync_records().await.expect("the first sync");
        let logical = live.fixture.messages[0].0.clone();
        let operation = live
            .worker
            .submit(&logical, &comail::Change::move_to(trash()))
            .expect("submit");
        live.mock.set(|state| state.apply_status = Some(400));

        // A refusal the PDS names is a bug: no second attempt.
        live.worker
            .push_pending()
            .await
            .expect("the first refusal drops the change");
        assert_eq!(live.worker.counts().unwrap().pending, 0);
        assert_eq!(live.mock.state().writes_calls, 0, "nothing was written");
        assert!(
            listed(&live.worker, &inbox(), &logical),
            "the view reverted to confirmed state"
        );
        assert!(!listed(&live.worker, &trash(), &logical));
        assert_eq!(
            live.worker
                .cache()
                .confirmed_state(&logical)
                .unwrap()
                .unwrap()
                .mailbox_ids,
            vec![inbox().clone()]
        );

        let events = drain(&mut live.events);
        assert!(
            events.iter().any(
                |event| matches!(event, Event::WriteRejected { operation_id, reason }
                    if *operation_id == operation && !reason.is_empty())
            ),
            "{events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Event::Fault(fault)
                    if fault.kind == "write-refused"
                        && fault.op.as_deref() == Some(operation.as_str())
                        && fault.detail.contains("400"))),
            "a write-refused fault names the operation: {events:?}"
        );
    })
    .await;
}

#[tokio::test]
async fn a_5xx_on_a_write_is_retried() {
    with_timeout(async {
        let mut live = live().await;
        live.worker.sync_records().await.expect("the first sync");
        let logical = live.fixture.messages[0].0.clone();
        let operation = live
            .worker
            .submit(&logical, &comail::Change::move_to(trash()))
            .expect("submit");
        live.mock.set(|state| state.apply_status = Some(503));

        let failure = live
            .worker
            .push_pending()
            .await
            .expect_err("a 5xx is retried");
        assert!(matches!(failure, Failure::Transport(_)), "{failure:?}");
        assert_eq!(live.worker.counts().unwrap().pending, 1, "still queued");
        assert!(
            listed(&live.worker, &trash(), &logical),
            "the view keeps it"
        );

        live.mock.set(|state| state.apply_status = None);
        live.worker.push_pending().await.expect("the retry lands");
        assert_eq!(live.worker.counts().unwrap().pending, 0);
        let events = drain(&mut live.events);
        assert!(
            !events.iter().any(|event| matches!(event, Event::Fault(_))),
            "a 5xx is not a bug: {events:?}"
        );
        assert!(
            events.iter().any(
                |event| matches!(event, Event::WriteConfirmed { operation_id }
                    if *operation_id == operation)
            ),
            "{events:?}"
        );
    })
    .await;
}

#[tokio::test]
async fn a_snapshot_that_does_not_verify_is_one_fault_across_syncs() {
    with_timeout(async {
        let fixture = fixture();
        let mock = Mock::new(&fixture);
        let (pds_url, _pds) = start_pds(mock.clone()).await;
        let (sign_in, _record, _clock, _storage) = signed_in(&pds_url);
        let base = start_mock(mock.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let (mut worker, mut events, _requests) = worker(sign_in, &mock, base, dir.path(), 1);
        // The commit's MAC verifies; its fold is not the records'.
        mock.set(|state| state.bad_snapshot = true);

        for _ in 0..3 {
            let failure = worker.sync().await.expect_err("the snapshot is bad");
            assert!(
                matches!(&failure, Failure::Bug(fault) if fault.kind == "snapshot-unverified"),
                "{failure:?}"
            );
            // It keeps retrying; the store is empty.
            assert!(worker.cache().cursor().unwrap().is_none());
        }

        let events = drain(&mut events);
        let faults: Vec<&Event> = events
            .iter()
            .filter(|event| matches!(event, Event::Fault(_)))
            .collect();
        assert_eq!(faults.len(), 1, "one fault kind per run: {events:?}");
        assert!(
            matches!(&faults[0], Event::Fault(fault) if fault.kind == "snapshot-unverified"),
            "{events:?}"
        );
    })
    .await;
}

#[tokio::test]
async fn a_bare_400_is_retried_not_undone() {
    with_timeout(async {
        let mut live = live().await;
        live.worker.sync_records().await.expect("the first sync");
        let logical = live.fixture.messages[0].0.clone();
        let operation = live
            .worker
            .submit(&logical, &comail::Change::move_to(trash()))
            .expect("submit");
        live.mock.set(|state| state.bare_refusals = 1);

        let failure = live
            .worker
            .push_pending()
            .await
            .expect_err("a bare 400 is retried like a network failure");
        assert!(matches!(failure, Failure::Transport(_)), "{failure:?}");
        assert_eq!(live.worker.counts().unwrap().pending, 1, "still queued");
        assert!(
            listed(&live.worker, &trash(), &logical),
            "the view keeps the change"
        );

        live.worker.push_pending().await.expect("the retry lands");
        assert_eq!(live.worker.counts().unwrap().pending, 0);
        assert!(listed(&live.worker, &trash(), &logical));
        let events = drain(&mut live.events);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::WriteRejected { .. })),
            "{events:?}"
        );
        assert!(
            events.iter().any(
                |event| matches!(event, Event::WriteConfirmed { operation_id, .. }
                    if *operation_id == operation)
            ),
            "{events:?}"
        );
    })
    .await;
}

#[tokio::test]
async fn bare_400s_keep_the_change_queued() {
    with_timeout(async {
        let mut live = live().await;
        live.worker.sync_records().await.expect("the first sync");
        let logical = live.fixture.messages[0].0.clone();
        live.worker
            .submit(&logical, &comail::Change::move_to(trash()))
            .expect("submit");
        live.mock.set(|state| state.bare_refusals = 20);

        for _ in 0..20 {
            assert!(live.worker.push_pending().await.is_err());
        }
        assert_eq!(live.worker.counts().unwrap().pending, 1, "never given up");
        assert!(listed(&live.worker, &trash(), &logical));

        live.worker
            .push_pending()
            .await
            .expect("it lands in the end");
        assert_eq!(live.worker.counts().unwrap().pending, 0);
        assert!(listed(&live.worker, &trash(), &logical));
        let events = drain(&mut live.events);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::WriteRejected { .. })),
            "{events:?}"
        );
    })
    .await;
}

#[tokio::test]
async fn a_missing_scope_asks_for_a_sign_in_and_keeps_the_change() {
    with_timeout(async {
        let mut live = live().await;
        live.worker.sync_records().await.expect("the first sync");
        let logical = live.fixture.messages[0].0.clone();
        live.worker
            .submit(&logical, &comail::Change::move_to(trash()))
            .expect("submit");
        live.mock.set(|state| state.scope_missing = true);

        // The grant predates a scope the write needs: the user signs in
        // again; nothing is reported and the change waits.
        assert!(matches!(
            live.worker.push_pending().await,
            Err(Failure::SignInAgain)
        ));
        assert_eq!(live.worker.counts().unwrap().pending, 1);
        assert!(listed(&live.worker, &trash(), &logical));
        let events = drain(&mut live.events);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::WriteRejected { .. } | Event::Fault(_))),
            "{events:?}"
        );

        // Signed in again, it lands.
        live.worker
            .push_pending()
            .await
            .expect("it lands after the sign-in");
        assert_eq!(live.worker.counts().unwrap().pending, 0);
        assert!(listed(&live.worker, &trash(), &logical));
    })
    .await;
}

#[tokio::test]
async fn two_intents_on_one_message_both_land_in_order() {
    with_timeout(async {
        let mut live = live().await;
        live.worker.sync_records().await.expect("the first sync");
        let logical = live.fixture.messages[0].0.clone();
        let trash = trash();

        live.worker
            .submit(&logical, &comail::Change::keyword("$seen", true))
            .expect("submit read");
        live.worker
            .submit(&logical, &comail::Change::move_to(trash.clone()))
            .expect("submit move");
        // Both are visible at once: read and in Trash.
        let view = live.worker.cache().message(&logical).unwrap().unwrap();
        assert!(view.keywords.contains(&"$seen".to_owned()));
        assert!(listed(&live.worker, &trash, &logical));
        assert_eq!(live.worker.counts().unwrap().pending, 2);

        live.worker.push_pending().await.expect("push both");
        assert_eq!(live.worker.counts().unwrap().pending, 0);
        assert_eq!(live.mock.state().writes_calls, 2, "one write each");
        let confirmed = live
            .worker
            .cache()
            .confirmed_state(&logical)
            .unwrap()
            .unwrap();
        assert_eq!(confirmed.mailbox_ids, vec![trash.clone()]);
        assert!(confirmed.keywords.contains(&"$seen".to_owned()));
        assert!(listed(&live.worker, &trash, &logical));
    })
    .await;
}

#[tokio::test]
async fn full_recovery_keeps_pending_intents_and_reapplies_them() {
    with_timeout(async {
        let mut live = live().await;
        live.worker.sync_records().await.expect("the first sync");
        let logical = live.fixture.messages[0].0.clone();
        let trash = trash();

        live.worker
            .submit(&logical, &comail::Change::move_to(trash.clone()))
            .expect("submit");

        // A foreign change arrives, but the incremental page's head is bad, so
        // the worker recovers fully instead.
        let state = live
            .worker
            .cache()
            .confirmed_state(&live.fixture.messages[1].0)
            .unwrap()
            .unwrap();
        let foreign = comail::intent::change(
            DID,
            &state,
            "foreign-seen",
            &comail::Change::keyword("$seen", true),
            "2026-12-12T12:00:00Z",
            "snapshot",
        )
        .unwrap();
        let mut next = live.fixture.entries.clone();
        merge(&mut next, &foreign);
        live.mock.advance(next, &tid(2));
        live.mock.set(|state| state.bad_head = true);

        live.worker.sync_records().await.expect("recovery");
        assert_eq!(live.worker.counts().unwrap().pending, 1, "kept");
        assert!(listed(&live.worker, &trash, &logical), "re-applied");
        assert_eq!(
            live.worker
                .cache()
                .confirmed_state(&logical)
                .unwrap()
                .unwrap()
                .mailbox_ids,
            vec![inbox().clone()]
        );

        // The push then confirms it on the recovered state.
        live.mock.set(|state| state.bad_head = false);
        live.worker.push_pending().await.expect("push");
        assert_eq!(live.worker.counts().unwrap().pending, 0);
        assert!(listed(&live.worker, &trash, &logical));
    })
    .await;
}

// --- logging ---------------------------------------------------------------

/// A sync and a write at debug must say what happened without ever carrying a
/// token, proof, nonce or record value (`AGENTS.md`, "Secrets and logs").
#[tokio::test]
async fn a_debug_log_carries_no_secrets() {
    with_timeout(async {
        let buffer = applog::SharedBuffer::new();
        // A process-wide subscriber: the test harness runs tests on a thread
        // pool, so a thread-local default is not reliably the thread the
        // worker's awaited future runs on.
        let _ = tracing::subscriber::set_global_default(applog::debug_subscriber(buffer.clone()));
        tracing::callsite::rebuild_interest_cache();

        let fixture = fixture();
        let mock = Mock::new(&fixture);
        let (pds_url, _pds) = start_pds(mock.clone()).await;
        let (sign_in, record, _clock, _storage) = signed_in(&pds_url);
        let base = start_mock(mock.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let (mut worker, mut events, _requests) = worker(sign_in, &mock, base, dir.path(), 1);

        worker.sync().await.expect("sync");
        let logical = fixture.messages[0].0.clone();
        worker
            .submit(&logical, &comail::Change::move_to(trash()))
            .expect("submit");
        worker.push_pending().await.expect("push");

        // A write fault: the PDS names a refusal, so the intent drops at once
        // and the app is offered a report.
        worker
            .submit(&logical, &comail::Change::keyword("$seen", true))
            .expect("submit");
        mock.set(|state| state.apply_status = Some(400));
        worker.push_pending().await.expect("the refusal drops it");
        let faults: Vec<mailsync::Fault> = drain(&mut events)
            .into_iter()
            .filter_map(|event| match event {
                Event::Fault(fault) => Some(fault),
                _ => None,
            })
            .collect();
        assert_eq!(faults.len(), 1, "one write fault");
        assert_eq!(faults[0].kind, "write-refused");

        let log = String::from_utf8(buffer.contents()).unwrap();

        // A report of that run: the faults, the pending writes, the counts and
        // the log's tail. It must carry none of the secrets either.
        let report = mailsync::Report {
            report_id: mailsync::report::new_report_id(),
            report_type: mailsync::ReportType::Error,
            version: env!("CARGO_PKG_VERSION").to_owned(),
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            created_at: mailsync::report::now(),
            from: mailsync::report::Sender::default(),
            message: String::new(),
            faults: faults
                .iter()
                .map(|fault| mailsync::FaultNote::new(fault, "2026-12-13T10:00:00Z"))
                .collect(),
            details: Some(mailsync::Details {
                pending: worker
                    .cache()
                    .pending()
                    .unwrap()
                    .iter()
                    .map(mailsync::PendingNote::from)
                    .collect(),
                counts: worker.counts().unwrap(),
                log: log.clone(),
            }),
        }
        .json();
        assert!(report.contains("write-refused"), "{report}");

        for secret in [
            record.access_token.as_str(),
            record.refresh_token.as_str(),
            record.dpop_key.as_str(),
            "delegation-token",
            "Subject 0",
            "Hello number 0.",
            "eyJ",
        ] {
            assert!(
                !secret.is_empty() && !log.contains(secret),
                "the log leaked {secret:?}:\n{log}"
            );
            for fault in &faults {
                assert!(
                    !fault.detail.contains(secret),
                    "a fault leaked {secret:?}: {fault:?}"
                );
            }
            assert!(
                !report.contains(secret),
                "a report leaked {secret:?}:\n{report}"
            );
        }
        assert!(log.contains("msg="), "the log was empty:\n{log}");
        assert!(log.contains("kind=write-refused"), "{log}");
    })
    .await;
}

// --- sending ---------------------------------------------------------------

fn queue(live: &mut Live) -> String {
    let recipients = ["bob@example.com".to_owned(), "alice@example.com".to_owned()];
    live.worker
        .queue_message(
            &raw(77),
            "me@example.com",
            &recipients,
            Duration::from_secs(3),
        )
        .expect("queue")
}

/// How many records of `collection` the mock's repo has.
fn records(live: &Live, collection: &str) -> usize {
    let state = live.mock.state();
    let of = |entry: &&Entry| entry.record.collection() == collection;
    state.entries.iter().filter(of).count()
}

/// The relay's answer to the one submission there is.
fn relay_answers(live: &Live, rev: &str, outcomes: Value) {
    let mut entries = live.mock.state().entries.clone();
    let intent = entries
        .iter()
        .find_map(|entry| match &entry.record {
            ComailRecord::SubmissionIntent(intent) => Some(intent.clone()),
            _ => None,
        })
        .expect("a submission");
    let name = "email.atmos.submissionResult";
    let record = ComailRecord::decode(
        name,
        &json!({
            "$type": name,
            "operationId": intent.operation_id,
            "requestDigest": intent.request_digest,
            "attempt": 1,
            "claimTokenSha256": "a".repeat(64),
            "outcomes": outcomes,
            "completedAt": "2026-12-12T14:00:00Z",
        }),
    )
    .expect("a result");
    entries.push(Entry {
        rkey: "result-1".to_owned(),
        record,
    });
    live.mock.advance(entries, rev);
}

#[tokio::test]
async fn a_message_is_uploaded_copied_to_sent_submitted_and_delivered() {
    with_timeout(async {
        let mut live = live().await;
        live.worker.sync().await.expect("first sync");
        let operation = queue(&mut live);
        assert_eq!(live.worker.cache().counts().unwrap().pending, 1);
        live.worker.push_outgoing().await.expect("push");

        assert_eq!(live.mock.state().uploads, 1);
        assert_eq!(
            live.mock.state().writes_calls,
            2,
            "the copy, then the intent"
        );
        let intent = live
            .mock
            .state()
            .entries
            .iter()
            .find_map(|entry| match &entry.record {
                ComailRecord::SubmissionIntent(intent) => Some(intent.clone()),
                _ => None,
            })
            .expect("submitted");
        assert_eq!(intent.recipients, ["alice@example.com", "bob@example.com"]);
        assert!(drain(&mut live.events).contains(&Event::MessageSubmitted {
            operation_id: operation.clone()
        }));
        assert_eq!(live.worker.cache().counts().unwrap().pending, 0);

        // In Sent, complete, without a download.
        let sent = comail::ids::standard_folder_id(DID, Role::Sent);
        let listed = live.worker.cache().messages_in(&sent).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].subject.as_deref(), Some("Subject 77"));

        relay_answers(
            &live,
            &tid(900),
            json!([
                { "recipient": "alice@example.com", "status": "accepted", "smtpCode": 250 },
                { "recipient": "bob@example.com", "status": "accepted", "smtpCode": 250 },
            ]),
        );
        live.worker.sync().await.expect("sync");
        assert!(drain(&mut live.events).contains(&Event::MessageDelivered {
            operation_id: operation.clone()
        }));
        let cache = live.worker.cache();
        assert!(cache.outgoing_message(&operation).unwrap().is_none());
        assert!(
            cache.read_body(&listed[0].blob_cid).unwrap().is_some(),
            "the Sent copy keeps its body"
        );
    })
    .await;
}

#[tokio::test]
async fn a_lost_answer_never_sends_twice() {
    with_timeout(async {
        let mut live = live().await;
        live.worker.sync().await.expect("first sync");
        let operation = queue(&mut live);
        // The copy lands, the answer is lost; then the same for the intent.
        for _ in 0..2 {
            live.mock.set(|state| state.drop_response = true);
            let failure = live.worker.push_outgoing().await;
            assert!(matches!(failure, Err(Failure::Transport(_))));
        }
        live.worker.push_outgoing().await.expect("the last attempt");
        assert_eq!(live.mock.state().uploads, 1);
        assert_eq!(live.mock.state().writes_calls, 2);
        assert_eq!(records(&live, "email.atmos.submissionIntent"), 1);
        let message = live.worker.cache().outgoing_message(&operation).unwrap();
        assert_eq!(message.unwrap().state, mailcache::OutgoingState::Submitted);
    })
    .await;
}

#[tokio::test]
async fn a_refused_message_is_kept_and_reported() {
    with_timeout(async {
        let mut live = live().await;
        live.worker.sync().await.expect("first sync");
        let operation = queue(&mut live);
        live.mock.set(|state| state.apply_status = Some(400));
        live.worker.push_outgoing().await.expect("decided");
        let events = drain(&mut live.events);
        assert!(events.contains(&Event::MessageFailed {
            operation_id: operation.clone()
        }));
        let cache = live.worker.cache();
        let message = cache.outgoing_message(&operation).unwrap().unwrap();
        assert_eq!(message.state, mailcache::OutgoingState::Failed);
        assert_eq!(cache.read_body(&message.blob_cid).unwrap(), Some(raw(77)));
        // Not tried again by itself.
        live.mock.set(|state| state.apply_status = None);
        live.worker.sync().await.expect("sync");
        assert_eq!(records(&live, "email.atmos.submissionIntent"), 0);
    })
    .await;
}

#[tokio::test]
async fn a_bounce_names_the_recipient() {
    with_timeout(async {
        let mut live = live().await;
        live.worker.sync().await.expect("first sync");
        let operation = queue(&mut live);
        // A whole sync sends too.
        live.worker.sync().await.expect("sync");
        relay_answers(
            &live,
            &tid(900),
            json!([
                { "recipient": "alice@example.com", "status": "accepted" },
                { "recipient": "bob@example.com", "status": "rejected", "smtpCode": 550 },
            ]),
        );
        live.worker.sync().await.expect("sync");
        assert!(drain(&mut live.events).contains(&Event::MessageFailed {
            operation_id: operation.clone()
        }));
        let message = live.worker.cache().outgoing_message(&operation).unwrap();
        assert_eq!(
            message.unwrap().undelivered,
            [(
                "bob@example.com".to_owned(),
                "rejected, SMTP 550".to_owned()
            )]
        );
    })
    .await;
}
