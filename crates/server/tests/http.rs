use std::path::PathBuf;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt as _;
use mail_server::{AppState, Config, Store, router};
use tower::ServiceExt as _;

pub fn state() -> AppState {
    AppState {
        config: Config {
            bind: "127.0.0.1:0".parse().unwrap(),
            public_url: Some("https://mail.example.com".into()),
            data_dir: PathBuf::new(),
        },
        store: Store::in_memory([7; 32]).unwrap(),
    }
}

#[tokio::test]
async fn health() {
    let response = router(state())
        .oneshot(Request::get("/health").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(body["ok"], true);
    assert_eq!(body["oauth"], true);
}

#[tokio::test]
async fn unknown_route_is_404() {
    let response = router(state())
        .oneshot(
            Request::get("/nope?code=secret")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}
