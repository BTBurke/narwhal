//! The signed-in Atmosphere identity: the account's handle, display name and
//! avatar, shown at the right end of the status bar.
//!
//! The handle comes from the DID document (`alsoKnownAs`), the display name
//! and avatar from the account's public profile record
//! (`app.bsky.actor.profile/self`) and its blob on the PDS. An account with
//! no profile record has no avatar or display name, and the status bar draws
//! initials instead. The handle isn't checked back against the DID (it is
//! the user's own document, shown to the user only).
//!
//! The last result is kept in the account's folder (`identity.json` and the
//! avatar's bytes), so a launch shows it at once; the worker refreshes it in
//! the background on each start, fetching the avatar again only when its
//! blob changed. Logs never carry the handle, name or picture.

use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context as _, anyhow, bail};
use gpui_kit::RenderImage;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const FILE: &str = "identity.json";
const AVATAR_FILE: &str = "avatar";
/// A profile avatar is at most 1 MB on Bluesky's PDS; allow some slack.
const MAX_AVATAR_BYTES: usize = 2 * 1024 * 1024;
/// Pixels a side, enough for the status bar's avatar on a 2x display.
const AVATAR_PX: u32 = 64;

/// What is kept between launches.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    /// Without the `@`.
    pub handle: Option<String>,
    pub display_name: Option<String>,
    /// The avatar blob's CID: unchanged means the cached picture is current.
    pub avatar_cid: Option<String>,
}

/// The identity as the UI shows it.
#[derive(Clone, Default)]
pub struct Identity {
    pub profile: Profile,
    /// Decoded and squared, ready to draw.
    pub avatar: Option<Arc<RenderImage>>,
}

impl std::fmt::Debug for Identity {
    // Events are logged at debug: no handle, name or picture in them.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Identity")
            .field("handle", &self.profile.handle.is_some())
            .field("display_name", &self.profile.display_name.is_some())
            .field("avatar", &self.avatar.is_some())
            .finish()
    }
}

/// The identity cached in `dir` (the account's folder), if any.
pub fn load(dir: &Path) -> Option<Identity> {
    let profile: Profile = serde_json::from_slice(&std::fs::read(dir.join(FILE)).ok()?).ok()?;
    let avatar = profile
        .avatar_cid
        .as_ref()
        .and_then(|_| std::fs::read(dir.join(AVATAR_FILE)).ok())
        .and_then(|bytes| decode_avatar(&bytes).ok());
    Some(Identity { profile, avatar })
}

/// Fetch the identity of `did` again, keep it in `dir`, and return it.
pub async fn refresh(did: &str, dir: &Path, http: &reqwest::Client) -> anyhow::Result<Identity> {
    let cached = load(dir)
        .map(|identity| identity.profile)
        .unwrap_or_default();
    let document = mailsync::resolve_document(did, http).await?;
    let handle = handle_of(&document);
    let pds = mailsync::service_endpoint(&document, "atproto_pds")
        .ok_or_else(|| anyhow!("the DID document names no PDS"))?
        .trim_end_matches('/')
        .to_owned();
    let (display_name, avatar_cid) = fetch_profile(http, &pds, did).await?;

    let avatar_path = dir.join(AVATAR_FILE);
    let avatar_bytes = match &avatar_cid {
        Some(cid) if cached.avatar_cid.as_ref() == Some(cid) && avatar_path.exists() => {
            Some(std::fs::read(&avatar_path)?)
        }
        Some(cid) => {
            let bytes = fetch_blob(http, &pds, did, cid).await?;
            write_atomic(&avatar_path, &bytes)?;
            Some(bytes)
        }
        None => {
            let _ = std::fs::remove_file(&avatar_path);
            None
        }
    };
    let avatar = match avatar_bytes {
        Some(bytes) => Some(decode_avatar(&bytes)?),
        None => None,
    };
    let profile = Profile {
        handle,
        display_name,
        avatar_cid,
    };
    write_atomic(&dir.join(FILE), &serde_json::to_vec(&profile)?)?;
    Ok(Identity { profile, avatar })
}

/// The first `at://` name in the document's `alsoKnownAs`.
pub fn handle_of(document: &Value) -> Option<String> {
    document
        .get("alsoKnownAs")?
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .find_map(|aka| aka.strip_prefix("at://"))
        .map(|handle| handle.trim_end_matches('/').to_lowercase())
        .filter(|handle| !handle.is_empty() && !handle.contains('/'))
}

/// The display name and avatar CID from a profile record's value.
pub fn profile_fields(value: &Value) -> (Option<String>, Option<String>) {
    let display_name = value
        .get("displayName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    let avatar_cid = value
        .get("avatar")
        .and_then(|avatar| avatar.get("ref"))
        .and_then(|r| r.get("$link"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    (display_name, avatar_cid)
}

/// The account's profile record: `(None, None)` when it has none.
async fn fetch_profile(
    http: &reqwest::Client,
    pds: &str,
    did: &str,
) -> anyhow::Result<(Option<String>, Option<String>)> {
    let response = http
        .get(format!("{pds}/xrpc/com.atproto.repo.getRecord"))
        .query(&[
            ("repo", did),
            ("collection", "app.bsky.actor.profile"),
            ("rkey", "self"),
        ])
        .send()
        .await
        .map_err(reqwest::Error::without_url)?;
    // A missing record is a 400 (RecordNotFound) on the reference PDS.
    if matches!(response.status().as_u16(), 400 | 404) {
        return Ok((None, None));
    }
    let record: Value = response
        .error_for_status()
        .map_err(reqwest::Error::without_url)?
        .json()
        .await
        .context("the profile record is not JSON")?;
    Ok(profile_fields(record.get("value").unwrap_or(&Value::Null)))
}

async fn fetch_blob(
    http: &reqwest::Client,
    pds: &str,
    did: &str,
    cid: &str,
) -> anyhow::Result<Vec<u8>> {
    let response = http
        .get(format!("{pds}/xrpc/com.atproto.sync.getBlob"))
        .query(&[("did", did), ("cid", cid)])
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(reqwest::Error::without_url)?;
    if response
        .content_length()
        .is_some_and(|n| n > MAX_AVATAR_BYTES as u64)
    {
        bail!("the avatar is larger than {MAX_AVATAR_BYTES} bytes");
    }
    let bytes = response
        .bytes()
        .await
        .map_err(reqwest::Error::without_url)?;
    if bytes.len() > MAX_AVATAR_BYTES {
        bail!("the avatar is larger than {MAX_AVATAR_BYTES} bytes");
    }
    Ok(bytes.to_vec())
}

/// Decode, crop to a centred square and shrink, into what the GPU takes.
fn decode_avatar(bytes: &[u8]) -> anyhow::Result<Arc<RenderImage>> {
    crate::remote_images::sniff(bytes).context("the avatar is not a known image type")?;
    let decoded = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .decode()?;
    let square =
        decoded.resize_to_fill(AVATAR_PX, AVATAR_PX, image::imageops::FilterType::Triangle);
    let mut pixels = square.into_rgba8();
    for px in pixels.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Profile, handle_of, load, profile_fields, write_atomic};
    use serde_json::json;

    #[test]
    fn the_handle_is_the_first_at_name() {
        let doc = json!({ "alsoKnownAs": ["https://example.com", "at://Alice.Example.com", "at://b.example"] });
        assert_eq!(handle_of(&doc).as_deref(), Some("alice.example.com"));
        assert_eq!(handle_of(&json!({ "alsoKnownAs": [] })), None);
        assert_eq!(handle_of(&json!({})), None);
        assert_eq!(
            handle_of(&json!({ "alsoKnownAs": ["at://did:plc:x/app.bsky"] })),
            None
        );
    }

    #[test]
    fn profile_fields_read_name_and_avatar_cid() {
        let value = json!({
            "displayName": "  Alice  ",
            "avatar": { "$type": "blob", "ref": { "$link": "bafkreiabc" }, "mimeType": "image/jpeg", "size": 1 }
        });
        assert_eq!(
            profile_fields(&value),
            (Some("Alice".into()), Some("bafkreiabc".into()))
        );
        assert_eq!(profile_fields(&json!({ "displayName": "" })), (None, None));
    }

    #[test]
    fn the_cache_round_trips_without_an_avatar() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(dir.path()).is_none());
        let profile = Profile {
            handle: Some("alice.example.com".into()),
            display_name: None,
            avatar_cid: None,
        };
        write_atomic(
            &dir.path().join("identity.json"),
            &serde_json::to_vec(&profile).unwrap(),
        )
        .unwrap();
        let loaded = load(dir.path()).unwrap();
        assert_eq!(loaded.profile, profile);
        assert!(loaded.avatar.is_none());
    }
}
