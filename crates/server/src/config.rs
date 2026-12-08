//! Settings from the environment. Development runs need none of them:
//! `just server` binds to the workspace's dev port on localhost and keeps its
//! data in `.server-data/`.

use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context as _, bail};

#[derive(Debug, Clone)]
pub struct Config {
    /// Where to listen. `MAIL_SERVER_BIND`, else `127.0.0.1:$MAIL_SERVER_PORT`
    /// (8787 when unset).
    pub bind: SocketAddr,
    /// The HTTPS origin the server is reached at from outside
    /// (`MAIL_SERVER_PUBLIC_URL`, e.g. the tunnel's hostname). It names the
    /// OAuth client (`{public_url}/oauth-client-metadata.json`), so it must
    /// stay the same between runs. Unset, the OAuth routes are off.
    pub public_url: Option<String>,
    /// SQLite database and the server secret (`MAIL_SERVER_DATA_DIR`,
    /// default `.server-data`).
    pub data_dir: PathBuf,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Config> {
        let bind = match std::env::var("MAIL_SERVER_BIND") {
            Ok(bind) => bind
                .parse()
                .with_context(|| format!("MAIL_SERVER_BIND={bind}"))?,
            Err(_) => {
                let port: u16 = std::env::var("MAIL_SERVER_PORT")
                    .ok()
                    .map(|p| p.parse().with_context(|| format!("MAIL_SERVER_PORT={p}")))
                    .transpose()?
                    .unwrap_or(8787);
                SocketAddr::from(([127, 0, 0, 1], port))
            }
        };
        let public_url = match std::env::var("MAIL_SERVER_PUBLIC_URL") {
            Ok(url) => Some(public_origin(&url)?),
            Err(_) => None,
        };
        let data_dir = std::env::var_os("MAIL_SERVER_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(".server-data"));
        Ok(Config {
            bind,
            public_url,
            data_dir,
        })
    }
}

/// An `https://host[:port]` origin, without a trailing slash or path.
fn public_origin(url: &str) -> anyhow::Result<String> {
    let trimmed = url.trim_end_matches('/');
    let Some(host) = trimmed.strip_prefix("https://") else {
        bail!(
            "MAIL_SERVER_PUBLIC_URL must start with https:// (a PDS only talks to HTTPS clients)"
        );
    };
    if host.is_empty() || host.contains(['/', '?', '#']) {
        bail!("MAIL_SERVER_PUBLIC_URL must be an origin with no path: {url}");
    }
    Ok(trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::public_origin;

    #[test]
    fn origins() {
        assert_eq!(
            public_origin("https://mail.example.com/").unwrap(),
            "https://mail.example.com"
        );
        assert!(public_origin("http://mail.example.com").is_err());
        assert!(public_origin("https://mail.example.com/x").is_err());
    }
}
