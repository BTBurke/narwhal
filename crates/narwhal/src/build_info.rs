//! What this build is, and which install service it signs in through.
//!
//! Release builds set `NARWHAL_VERSION` at compile time
//! (`.github/workflows/release.yml`): the build's name in logs, bug reports
//! and the user agent (e.g. `0.1.0-alpha.3+1a2b3c4`). Unset, the crate
//! version.
//!
//! The install service (`docs/signing-in.md`) is `NARWHAL_INSTALLS` at run
//! time, a domain like `narwhal.at`. Unset, a release build uses
//! `narwhal.at` and a debug build (`just dev`) runs on synthetic mail; set
//! empty, any build runs on synthetic mail.

/// This build's version.
pub fn version() -> &'static str {
    match option_env!("NARWHAL_VERSION") {
        Some(version) if !version.is_empty() => version,
        _ => env!("CARGO_PKG_VERSION"),
    }
}

/// This build's version, if it is a published release: only those update
/// themselves. A workflow run without a tag is `dev-COMMIT`, not a version.
pub fn release() -> Option<update::Version> {
    option_env!("NARWHAL_VERSION").and_then(|version| update::Version::parse(version).ok())
}

/// The user agent for our HTTP clients.
pub fn user_agent() -> String {
    format!("atmosphere-mail/{}", version())
}

/// The install service's domain, or `None` for synthetic mail.
pub fn installs() -> Option<String> {
    resolve_installs(
        std::env::var("NARWHAL_INSTALLS").ok(),
        (!cfg!(debug_assertions)).then_some(DEFAULT_INSTALLS),
    )
}

/// Where release builds sign in.
const DEFAULT_INSTALLS: &str = "narwhal.at";

fn resolve_installs(from_env: Option<String>, default: Option<&str>) -> Option<String> {
    let chosen = match from_env {
        Some(value) => value,
        None => default?.to_owned(),
    };
    let chosen = chosen.trim();
    (!chosen.is_empty()).then(|| chosen.to_owned())
}

#[cfg(test)]
mod tests {
    use super::resolve_installs;

    const DEFAULT: Option<&str> = Some("narwhal.at");

    #[test]
    fn the_environment_wins_over_the_default() {
        assert_eq!(
            resolve_installs(Some("example.com".into()), DEFAULT).as_deref(),
            Some("example.com")
        );
    }

    #[test]
    fn the_default_applies_only_when_unset() {
        assert_eq!(
            resolve_installs(None, DEFAULT).as_deref(),
            Some("narwhal.at")
        );
        assert_eq!(resolve_installs(None, None), None);
    }

    #[test]
    fn an_empty_variable_means_synthetic_mail() {
        assert_eq!(resolve_installs(Some(String::new()), DEFAULT), None);
        assert_eq!(resolve_installs(Some("  ".into()), DEFAULT), None);
    }
}
