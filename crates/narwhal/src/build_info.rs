//! What this build is, and which sign-in server it talks to.
//!
//! Release builds set two variables at compile time
//! (`.github/workflows/release.yml`):
//!
//! - `NARWHAL_VERSION`: the build's name in logs, bug reports and the user
//!   agent (e.g. `0.1.0-alpha.3+1a2b3c4`). Unset, the crate version.
//! - `NARWHAL_DEFAULT_SERVER`: the sign-in server when `MAIL_SERVER_URL` is
//!   unset (`https://mail.narwhal.at`). Unset, as in `just dev`, a launch
//!   without `MAIL_SERVER_URL` runs on synthetic mail.
//!
//! At run time `MAIL_SERVER_URL` always wins, and setting it empty turns the
//! server off (synthetic mail) even in a release build.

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

/// The sign-in server this launch uses, or `None` for synthetic mail.
pub fn server_url() -> Option<String> {
    resolve_server(
        std::env::var("MAIL_SERVER_URL").ok(),
        option_env!("NARWHAL_DEFAULT_SERVER"),
    )
}

fn resolve_server(from_env: Option<String>, default: Option<&str>) -> Option<String> {
    let chosen = match from_env {
        Some(value) => value,
        None => default?.to_owned(),
    };
    let chosen = chosen.trim();
    (!chosen.is_empty()).then(|| chosen.to_owned())
}

#[cfg(test)]
mod tests {
    use super::resolve_server;

    const DEFAULT: Option<&str> = Some("https://mail.narwhal.at");

    #[test]
    fn the_environment_wins_over_the_default() {
        assert_eq!(
            resolve_server(Some("https://mail.example.com".into()), DEFAULT).as_deref(),
            Some("https://mail.example.com")
        );
    }

    #[test]
    fn the_default_applies_only_when_unset() {
        assert_eq!(
            resolve_server(None, DEFAULT).as_deref(),
            Some("https://mail.narwhal.at")
        );
        assert_eq!(resolve_server(None, None), None);
    }

    #[test]
    fn an_empty_variable_turns_the_server_off() {
        assert_eq!(resolve_server(Some(String::new()), DEFAULT), None);
        assert_eq!(resolve_server(Some("  ".into()), DEFAULT), None);
        assert_eq!(resolve_server(None, Some("")), None);
    }
}
