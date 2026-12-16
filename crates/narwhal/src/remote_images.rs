//! Remote images in mail, fetched only when the reader asks for them.
//!
//! gpui keeps its default `NullHttpClient`, so nothing in the UI (an `img`
//! with a URL, a Markdown image) can reach the network by itself. This
//! module fetches exactly the URLs a "Load images" click hands it, off the
//! UI thread, and keeps the decoded results in a cache keyed by URL.

use std::collections::HashMap;
use std::io::{Cursor, Read as _};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context as _, bail};
use gpui_kit::*;

/// Largest response body accepted.
const MAX_BYTES: u64 = 8 << 20;
/// Wider images are scaled down to this before display: twice the reading
/// column, enough for HiDPI. At 2000 px, thirty newsletter images held
/// ~130 MB decoded.
const MAX_WIDTH: u32 = 1280;
/// Fetches in flight at once.
const PARALLEL: usize = 6;

pub(crate) enum ImageState {
    Loading,
    Loaded {
        image: Arc<RenderImage>,
        width: u32,
        height: u32,
    },
    Failed,
}

#[derive(Default)]
pub(crate) struct RemoteImages {
    states: HashMap<String, ImageState>,
    /// Bumped whenever an image starts or finishes loading, so open
    /// readers know to measure their layout again.
    generation: u64,
}

/// Changes with every image state change.
pub(crate) fn generation(cx: &App) -> u64 {
    cx.try_global::<RemoteImages>().map_or(0, |r| r.generation)
}

impl Global for RemoteImages {}

/// What has happened to this URL, if it was ever requested.
pub(crate) fn state<'a>(url: &str, cx: &'a App) -> Option<&'a ImageState> {
    cx.try_global::<RemoteImages>()?.states.get(url)
}

/// How many of `urls` were requested, and how many of those are done.
pub(crate) fn progress(urls: &[String], cx: &App) -> (usize, usize) {
    urls.iter()
        .fold((0, 0), |(asked, done), u| match state(u, cx) {
            None => (asked, done),
            Some(ImageState::Loading) => (asked + 1, done),
            Some(_) => (asked + 1, done + 1),
        })
}

/// Fetch every URL not fetched before, a few at a time, redrawing as each
/// arrives.
pub(crate) fn load(urls: Vec<String>, cx: &mut App) {
    let images = cx.default_global::<RemoteImages>();
    let mut todo: Vec<String> = Vec::new();
    for url in urls {
        if !images.states.contains_key(&url) && !todo.contains(&url) {
            images.states.insert(url.clone(), ImageState::Loading);
            todo.push(url);
        }
    }
    if todo.is_empty() {
        return;
    }
    images.generation += 1;
    cx.refresh_windows();
    cx.spawn(async move |cx| {
        for chunk in todo.chunks(PARALLEL) {
            let tasks: Vec<_> = chunk
                .iter()
                .map(|url| {
                    let url = url.clone();
                    cx.background_spawn(async move { fetch(&url) })
                })
                .collect();
            for (url, task) in chunk.iter().zip(tasks) {
                let result = task.await;
                cx.update(|cx| {
                    let state = match result {
                        Ok((image, width, height)) => ImageState::Loaded {
                            image,
                            width,
                            height,
                        },
                        Err(err) => {
                            tracing::warn!(
                                url = short(url),
                                error = %format!("{err:#}"),
                                "remote image"
                            );
                            ImageState::Failed
                        }
                    };
                    let images = cx.default_global::<RemoteImages>();
                    images.states.insert(url.clone(), state);
                    images.generation += 1;
                    cx.refresh_windows();
                });
            }
        }
    })
    .detach();
}

/// A URL for logs: scheme and host only, no tracking tokens.
fn short(url: &str) -> &str {
    let after = url.find("://").map_or(0, |i| i + 3);
    let end = url[after..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |i| after + i);
    &url[..end]
}

fn client() -> anyhow::Result<&'static reqwest::blocking::Client> {
    static CLIENT: OnceLock<Result<reqwest::blocking::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            // reqwest is built without a TLS provider (the default, aws-lc,
            // needs a native build); ring is already in the cargo cache.
            let _ = rustls::crypto::ring::default_provider().install_default();
            reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(15))
                .redirect(reqwest::redirect::Policy::limited(5))
                // A plain browser-like agent: no app name or version to
                // fingerprint the reader by.
                .user_agent("Mozilla/5.0")
                .build()
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(|e| anyhow::anyhow!("http client: {e}"))
}

/// Download, check and prepare one image. Runs on a background thread.
fn fetch(url: &str) -> anyhow::Result<(Arc<RenderImage>, u32, u32)> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        bail!("not an http(s) URL");
    }
    // reqwest's errors carry the full URL; keep tracking tokens out of logs.
    let response = client()?
        .get(url)
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(reqwest::Error::without_url)?;
    if response.content_length().is_some_and(|n| n > MAX_BYTES) {
        bail!("larger than {MAX_BYTES} bytes");
    }
    let mut bytes = Vec::new();
    response.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        bail!("larger than {MAX_BYTES} bytes");
    }
    sniff(&bytes).context("not a PNG, JPEG, GIF, WebP or BMP image")?;
    // Decode here, off the UI thread, into what the GPU takes (BGRA). Left
    // to `img`, decoding happens lazily at first paint and the reader isn't
    // redrawn when it finishes. GIFs keep their first frame (see
    // `mail_body::loaded_image` on animation cost).
    let mut decoder = image::ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = image::ImageDecoder::orientation(&mut decoder)?;
    let mut decoded = image::DynamicImage::from_decoder(decoder)?;
    decoded.apply_orientation(orientation);
    // Big photos cost memory at every size; shrink them once here.
    if decoded.width() > MAX_WIDTH {
        let height = (u64::from(decoded.height()) * u64::from(MAX_WIDTH)
            / u64::from(decoded.width()))
        .max(1) as u32;
        decoded = decoded.resize(MAX_WIDTH, height, image::imageops::FilterType::Triangle);
    }
    let (width, height) = (decoded.width(), decoded.height());
    let mut pixels = decoded.into_rgba8();
    for px in pixels.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let frame = image::Frame::new(pixels);
    Ok((Arc::new(RenderImage::new(vec![frame])), width, height))
}

/// The image type from its first bytes. SVG (scriptable, and a different
/// renderer) and anything unknown are refused.
pub(crate) fn sniff(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(ImageFormat::Png)
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(ImageFormat::Jpeg)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(ImageFormat::Gif)
    } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(ImageFormat::Webp)
    } else if bytes.starts_with(b"BM") {
        Some(ImageFormat::Bmp)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{short, sniff};
    use gpui_kit::ImageFormat;

    #[test]
    fn sniffs_formats() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\nrest"), Some(ImageFormat::Png));
        assert_eq!(sniff(b"GIF89a..."), Some(ImageFormat::Gif));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some(ImageFormat::Webp));
        assert_eq!(sniff(b"<svg xmlns=..."), None);
    }

    #[test]
    fn logs_hide_paths() {
        assert_eq!(
            short("https://t.example.com/o/abc?id=1"),
            "https://t.example.com"
        );
    }
}
