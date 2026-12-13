//! `POST /reports`: the app's bug reports (`docs/reports.md`). Authenticated
//! with the device's grant, stored with the grant's DID, idempotent by
//! `report_id`, one grant's day capped, and nothing from the body logged.

use std::path::PathBuf;

use atproto_identity::key::{KeyData, KeyType, generate_key, to_public};
use atproto_oauth::dpop::dpop_with_nonce;
use atproto_oauth::jwk::{generate as generate_jwk, thumbprint};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt as _;
use narwhal_server::keys::Sealer;
use narwhal_server::reports::REPORTS_PER_DAY;
use narwhal_server::upstream::{now, sha256_hex};
use narwhal_server::{AppState, Config, Store, router};
use serde_json::{Value, json};
use tower::ServiceExt as _;

const ISSUER: &str = "https://mail.example.com";
const DID: &str = "did:plc:testuser";
const SESSION: &str = "session-1";
const ACCESS: &str = "device-access-token";

fn state(data_dir: PathBuf) -> AppState {
    let config = Config {
        bind: "127.0.0.1:0".parse().unwrap(),
        public_url: Some(ISSUER.into()),
        data_dir,
        dev: false,
        dns: vec![],
    };
    AppState::new(config, Store::in_memory([13; 32]).unwrap()).unwrap()
}

/// Store a session and a grant bound to `key`, as a sign-in does.
async fn signed_in(state: &AppState, key: &KeyData) {
    let jwk = generate_jwk(&to_public(key).unwrap()).unwrap();
    let jkt = thumbprint(&jwk).unwrap();
    let secrets = json!({
        "dpop_key": key.to_string(),
        "access_token": ACCESS,
        "refresh_token": "refresh",
    });
    let sealed = Sealer::new(state.store.secret())
        .seal(
            &format!("upstream-session:{SESSION}"),
            &serde_json::to_vec(&secrets).unwrap(),
        )
        .unwrap();
    let hash = sha256_hex(ACCESS);
    let expires = now() + 3600;
    state
        .store
        .with_db(move |db| {
            db.execute(
                "INSERT INTO upstream_sessions (id, did, pds, issuer, scope, secrets, access_expires_at, created_at, refreshed_at)
                 VALUES (?1, ?2, 'https://pds.example', 'https://pds.example', 'atproto', ?3, ?4, ?4, ?4)",
                rusqlite::params![SESSION, DID, sealed, expires],
            )?;
            db.execute(
                "INSERT INTO grants (id, did, session_id, dpop_jkt, scope, created_at, last_used_at)
                 VALUES ('grant-1', ?1, ?2, ?3, 'atproto', ?4, ?4)",
                rusqlite::params![DID, SESSION, jkt, now()],
            )?;
            db.execute(
                "INSERT INTO grant_tokens (hash, grant_id, kind, expires_at)
                 VALUES (?1, 'grant-1', 'access', ?2)",
                rusqlite::params![hash, expires],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

fn proof(state: &AppState, key: &KeyData) -> String {
    let nonce = state.authz.as_ref().unwrap().nonce();
    dpop_with_nonce(
        key,
        "POST",
        &format!("{ISSUER}/reports"),
        Some(ACCESS),
        &nonce,
    )
    .unwrap()
    .0
}

async fn post(state: &AppState, key: Option<&KeyData>, body: &[u8]) -> (StatusCode, Vec<u8>) {
    let mut request = Request::post("/reports").header("content-type", "application/json");
    if let Some(key) = key {
        request = request
            .header("authorization", format!("DPoP {ACCESS}"))
            .header("dpop", proof(state, key));
    }
    let response = router(state.clone())
        .oneshot(request.body(Body::from(body.to_vec())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = response
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (status, body)
}

fn id(n: u8) -> String {
    format!("0f8fad5b-d9cb-469f-a165-70867728950{n:01x}")
}

fn report(report_id: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "report_id": report_id,
        "version": "0.1.0",
        "os": "linux",
        "arch": "x86_64",
        "created_at": "2026-12-13T10:00:00Z",
        "faults": [{
            "kind": "write-refused",
            "detail": "HTTP 400 InvalidRequest",
            "op": "11111111-2222-4333-8444-555555555555",
            "at": "2026-12-13T10:00:00Z",
        }],
        "pending": [],
        "counts": { "records": 10 },
        "log": "ts=2026-12-13T10:00:00.000Z level=info target=mailsync::worker msg=\"sync done\"\n",
    }))
    .unwrap()
}

fn reports_dir(state: &AppState) -> PathBuf {
    state.config.data_dir.join("reports")
}

#[tokio::test]
async fn a_report_needs_the_devices_grant() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path().to_path_buf());
    let key = generate_key(KeyType::P256Private).unwrap();
    signed_in(&state, &key).await;

    let (status, _) = post(&state, None, &report(&id(1))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(
        !reports_dir(&state).exists(),
        "nothing is stored without a grant"
    );
}

#[tokio::test]
async fn a_report_is_stored_with_the_grants_did() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path().to_path_buf());
    let key = generate_key(KeyType::P256Private).unwrap();
    signed_in(&state, &key).await;

    // The body claims another account: the grant's DID wins.
    let mut body: Value = serde_json::from_slice(&report(&id(2))).unwrap();
    body["did"] = json!("did:plc:someoneelse");
    let (status, answer) = post(&state, Some(&key), &serde_json::to_vec(&body).unwrap()).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&answer)
    );
    let answer: Value = serde_json::from_slice(&answer).unwrap();
    assert_eq!(answer["id"], id(2));

    let files = std::fs::read_dir(reports_dir(&state))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    assert_eq!(files.len(), 1);
    let name = files[0].file_name().unwrap().to_str().unwrap().to_owned();
    assert!(name.ends_with(&format!("-{}.json", id(2))), "{name}");
    assert!(name.starts_with("20"), "the date leads: {name}");
    let stored: Value = serde_json::from_slice(&std::fs::read(&files[0]).unwrap()).unwrap();
    assert_eq!(stored["did"], DID);
    assert_eq!(stored["report_id"], id(2));
    assert_eq!(stored["faults"][0]["kind"], "write-refused");
    assert!(stored["received_at"].as_str().unwrap().contains('T'));
}

#[tokio::test]
async fn a_resend_answers_the_same_and_stores_one() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path().to_path_buf());
    let key = generate_key(KeyType::P256Private).unwrap();
    signed_in(&state, &key).await;

    let (first, first_answer) = post(&state, Some(&key), &report(&id(3))).await;
    let (again, again_answer) = post(&state, Some(&key), &report(&id(3))).await;
    assert_eq!(first, StatusCode::OK);
    assert_eq!(again, StatusCode::OK);
    assert_eq!(first_answer, again_answer);
    assert_eq!(
        std::fs::read_dir(reports_dir(&state)).unwrap().count(),
        1,
        "one file"
    );
}

#[tokio::test]
async fn a_bad_id_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path().to_path_buf());
    let key = generate_key(KeyType::P256Private).unwrap();
    signed_in(&state, &key).await;

    for report_id in ["", "not-a-uuid", "../escape"] {
        let (status, answer) = post(&state, Some(&key), &report(report_id)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{report_id}");
        let answer: Value = serde_json::from_slice(&answer).unwrap();
        assert_eq!(answer["error"], "InvalidRequest");
    }
    assert!(!reports_dir(&state).exists());
}

#[tokio::test]
async fn a_body_over_one_mib_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path().to_path_buf());
    let key = generate_key(KeyType::P256Private).unwrap();
    signed_in(&state, &key).await;

    let big = vec![b' '; 1024 * 1024 + 1];
    let (status, _) = post(&state, Some(&key), &big).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(!reports_dir(&state).exists());
}

#[tokio::test]
async fn a_grant_leaves_at_most_fifty_a_day() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path().to_path_buf());
    let key = generate_key(KeyType::P256Private).unwrap();
    signed_in(&state, &key).await;

    for n in 0..REPORTS_PER_DAY {
        let report_id = format!("0f8fad5b-d9cb-469f-a165-7086772895{n:02x}");
        let (status, _) = post(&state, Some(&key), &report(&report_id)).await;
        assert_eq!(status, StatusCode::OK, "report {n}");
    }
    let (status, answer) = post(
        &state,
        Some(&key),
        &report("aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee"),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let answer: Value = serde_json::from_slice(&answer).unwrap();
    assert_eq!(answer["error"], "RateLimitExceeded");
    assert_eq!(
        std::fs::read_dir(reports_dir(&state)).unwrap().count() as i64,
        REPORTS_PER_DAY
    );
}

#[tokio::test]
async fn nothing_from_a_report_is_logged() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path().to_path_buf());
    let key = generate_key(KeyType::P256Private).unwrap();
    signed_in(&state, &key).await;

    let buffer = applog::SharedBuffer::new();
    let _ = tracing::subscriber::set_global_default(applog::debug_subscriber(buffer.clone()));
    tracing::callsite::rebuild_interest_cache();

    let secret = "Subject hidden and body text nobody should log";
    let mut body: Value = serde_json::from_slice(&report(&id(4))).unwrap();
    body["log"] = json!(format!("ts=now level=info msg=\"{secret}\"\n"));
    let (status, _) = post(&state, Some(&key), &serde_json::to_vec(&body).unwrap()).await;
    assert_eq!(status, StatusCode::OK);

    let log = String::from_utf8(buffer.contents()).unwrap();
    assert!(log.contains("report stored"), "{log}");
    assert!(
        !log.contains(secret),
        "the log leaked a report body:\n{log}"
    );
    assert!(!log.contains("write-refused"), "{log}");
    assert!(log.contains(&id(4)), "{log}");
    // The file itself does carry it; the log is what must not.
    let stored = std::fs::read_dir(reports_dir(&state))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert!(
        std::fs::read_to_string(stored)
            .unwrap()
            .contains("Subject hidden")
    );
}

/// The store's own bookkeeping: a duplicate row and a day's count.
#[tokio::test]
async fn the_reports_table_counts_and_dedupes() {
    let state = state(std::env::temp_dir());
    assert_eq!(
        state
            .store
            .report_status(id(5), DID.into(), "2026-12-13".into(), 2)
            .await
            .unwrap(),
        narwhal_server::store::ReportStatus::New
    );
    state
        .store
        .add_report(id(5), DID.into(), "2026-12-13".into(), 10)
        .await
        .unwrap();
    assert_eq!(
        state
            .store
            .report_status(id(5), DID.into(), "2026-12-13".into(), 2)
            .await
            .unwrap(),
        narwhal_server::store::ReportStatus::Duplicate
    );
    state
        .store
        .add_report(id(6), DID.into(), "2026-12-13".into(), 10)
        .await
        .unwrap();
    assert_eq!(
        state
            .store
            .report_status(id(7), DID.into(), "2026-12-13".into(), 2)
            .await
            .unwrap(),
        narwhal_server::store::ReportStatus::Limit
    );
    // Another day and another account are their own counts.
    assert_eq!(
        state
            .store
            .report_status(id(7), DID.into(), "2026-12-14".into(), 2)
            .await
            .unwrap(),
        narwhal_server::store::ReportStatus::New
    );
    assert_eq!(
        state
            .store
            .report_status(id(7), "did:plc:other".into(), "2026-12-13".into(), 2)
            .await
            .unwrap(),
        narwhal_server::store::ReportStatus::New
    );
}
