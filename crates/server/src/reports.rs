//! `POST /reports`: the app's bug reports (`docs/reports.md`).
//!
//! A device sends a report with its own grant (the same DPoP-authenticated
//! access token as the app's other calls). The account is the grant's DID,
//! never the body's; the body is a JSON object the app made, capped at 1 MiB.
//! A stored report is `<data dir>/reports/<YYYY-MM-DD>-<report_id>.json` with
//! `did` and `received_at` added. A resend of the same `report_id` answers the
//! same id without storing a second copy, and one grant may leave at most 50
//! reports a day.
//!
//! Nothing from the body is logged: only the id and its size (`AGENTS.md`,
//! "Secrets and logs").

use std::path::Path;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use tracing::warn;

use crate::store::ReportStatus;
use crate::{AppState, xrpc_error};

/// The most a report may be: a log tail of 512 KiB plus the rest.
pub const MAX_REPORT_BODY: usize = 1024 * 1024;

/// How many reports one grant may leave in a day.
pub const REPORTS_PER_DAY: i64 = 50;

pub async fn post_report(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let authz = crate::authz(&state).map_err(IntoResponse::into_response)?;
    let grant = authz
        .authenticate(&headers, "POST", "/reports")
        .await
        .map_err(IntoResponse::into_response)?;

    let mut value: serde_json::Value = serde_json::from_slice(&body).map_err(|_| {
        xrpc_error(
            StatusCode::BAD_REQUEST,
            "InvalidRequest",
            "the report is not JSON",
        )
    })?;
    let Some(object) = value.as_object_mut() else {
        return Err(xrpc_error(
            StatusCode::BAD_REQUEST,
            "InvalidRequest",
            "the report is not a JSON object",
        ));
    };
    let report_id = object
        .get("report_id")
        .and_then(|id| id.as_str())
        .unwrap_or_default()
        .to_owned();
    if !is_report_id(&report_id) {
        return Err(xrpc_error(
            StatusCode::BAD_REQUEST,
            "InvalidRequest",
            "the report needs a UUID report_id",
        ));
    }

    let day = today();
    match state
        .store
        .report_status(
            report_id.clone(),
            grant.did.clone(),
            day.clone(),
            REPORTS_PER_DAY,
        )
        .await
    {
        Ok(ReportStatus::Duplicate) => return Ok(stored(&report_id)),
        Ok(ReportStatus::Limit) => {
            return Err(xrpc_error(
                StatusCode::TOO_MANY_REQUESTS,
                "RateLimitExceeded",
                "at most 50 reports per account per day",
            ));
        }
        Ok(ReportStatus::New) => {}
        Err(error) => {
            warn!(error = %error, "a report could not be checked");
            return Err(xrpc_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "InternalServerError",
                "the report could not be stored",
            ));
        }
    }

    // The account comes from the grant; the body's own claim is replaced.
    object.insert("did".into(), grant.did.clone().into());
    object.insert("received_at".into(), now().into());
    let bytes = serde_json::to_vec_pretty(&value).map_err(|_| {
        xrpc_error(
            StatusCode::BAD_REQUEST,
            "InvalidRequest",
            "the report could not be written",
        )
    })?;
    let path = state
        .config
        .data_dir
        .join("reports")
        .join(format!("{day}-{report_id}.json"));
    if let Err(error) = write_report(&path, bytes.clone()).await {
        warn!(error = %error, "a report could not be written");
        return Err(xrpc_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "InternalServerError",
            "the report could not be stored",
        ));
    }
    match state
        .store
        .add_report(report_id.clone(), grant.did.clone(), day, bytes.len())
        .await
    {
        Ok(()) => {
            // What went and how big, never what it says.
            tracing::info!(id = %report_id, bytes = bytes.len(), "report stored");
            Ok(stored(&report_id))
        }
        Err(error) => {
            warn!(error = %error, "a report could not be recorded");
            let _ = std::fs::remove_file(&path);
            Err(xrpc_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "InternalServerError",
                "the report could not be stored",
            ))
        }
    }
}

fn stored(report_id: &str) -> Response {
    axum::Json(serde_json::json!({ "id": report_id })).into_response()
}

/// Write the file off the async runtime's threads.
async fn write_report(path: &Path, bytes: Vec<u8>) -> std::io::Result<()> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, &bytes)
    })
    .await
    .map_err(std::io::Error::other)?
}

/// A UUID-shaped report id: eight, four, four, four and twelve lowercase hex
/// digits. It names the file, so nothing else may appear in it.
pub fn is_report_id(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && [8, 4, 4, 4, 12].iter().zip(&groups).all(|(len, group)| {
            group.len() == *len
                && group
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        })
}

fn today() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_uuid_shaped_ids_name_a_file() {
        assert!(is_report_id("0f8fad5b-d9cb-469f-a165-70867728950e"));
        for bad in [
            "",
            "0f8fad5b-d9cb-469f-a165-7086772895",
            "0F8FAD5B-D9CB-469F-A165-70867728950E",
            "../0f8fad5b-d9cb-469f-a165-70867728950e",
            "0f8fad5b_d9cb_469f_a165_70867728950e",
        ] {
            assert!(!is_report_id(bad), "{bad}");
        }
    }
}
