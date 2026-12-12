//! `mailsync`: the development and live-check CLI for the sync worker.
//!
//! It never prints a token, key, record value or body: counts, revs, CIDs and
//! short reasons only (`docs/local-store.md`, "Privacy").
//!
//! ```text
//! mailsync --server https://mail.example.com sign-in someone.example [--print-url]
//! mailsync --server https://mail.example.com sync
//! mailsync counts
//! mailsync sign-out
//! ```
//!
//! Common options: `--server URL` (or `MAIL_SERVER_URL`), `--store keyring|file`
//! (or `MAIL_SIGNIN_STORE`), `--data-dir DIR`, `--account NAME`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

use anyhow::{Context, anyhow};
use signin::{FileStorage, KeyringStorage, SignIn, SignedIn, Storage};

const DEFAULT_ACCOUNT: &str = "default";

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("mailsync: {error:#}");
        std::process::exit(1);
    }
}

async fn run() -> anyhow::Result<()> {
    let args = parse(std::env::args().skip(1))?;
    match args.command.clone() {
        Subcommand::Help => {
            print!("{USAGE}");
            Ok(())
        }
        Subcommand::SignIn(handle) => sign_in(&args, &handle).await,
        Subcommand::Sync => sync(&args).await,
        Subcommand::Counts => counts(&args).await,
        Subcommand::SignOut => sign_out(&args),
    }
}

#[derive(Debug, Clone)]
struct Args {
    server: Option<String>,
    store: StoreKind,
    data_dir: Option<PathBuf>,
    account: String,
    print_url: bool,
    command: Subcommand,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoreKind {
    Keyring,
    File,
}

#[derive(Debug, Clone)]
enum Subcommand {
    SignIn(String),
    Sync,
    Counts,
    SignOut,
    Help,
}

const USAGE: &str = "\
mailsync: sync a signed-in account's mailbox to the local store

Usage:
  mailsync [OPTIONS] sign-in <handle>
  mailsync [OPTIONS] sync
  mailsync [OPTIONS] counts
  mailsync [OPTIONS] sign-out

Options:
  --server URL              The sign-in server (or MAIL_SERVER_URL)
  --store keyring|file      Where the session lives (or MAIL_SIGNIN_STORE).
                            `file` is for headless development machines with
                            no OS keyring: it writes a 0600 JSON file under the
                            accounts directory and is not for real mail.
  --data-dir DIR            The data directory (default: dirs::data_dir())
  --account NAME            The stored account key (default: `default`)
  --print-url               For sign-in: print the URL instead of opening it
  -h, --help                This text
";

fn parse<I: Iterator<Item = String>>(mut args: I) -> anyhow::Result<Args> {
    let mut server = std::env::var("MAIL_SERVER_URL").ok();
    let mut store = match std::env::var("MAIL_SIGNIN_STORE") {
        Ok(value) if value.eq_ignore_ascii_case("file") => StoreKind::File,
        Ok(value) if value.is_empty() || value.eq_ignore_ascii_case("keyring") => {
            StoreKind::Keyring
        }
        Ok(_) => return Err(anyhow!("MAIL_SIGNIN_STORE must be `keyring` or `file`")),
        Err(_) => StoreKind::Keyring,
    };
    let mut data_dir = None;
    let mut account = std::env::var("MAIL_ACCOUNT").unwrap_or_else(|_| DEFAULT_ACCOUNT.into());
    let mut print_url = false;
    let mut positionals = Vec::new();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--server" => {
                server = Some(next_value(&mut args, "--server")?);
            }
            "--store" => {
                let value = next_value(&mut args, "--store")?;
                store = match value.to_ascii_lowercase().as_str() {
                    "file" => StoreKind::File,
                    "keyring" => StoreKind::Keyring,
                    _ => return Err(anyhow!("--store must be `keyring` or `file`")),
                };
            }
            "--data-dir" => {
                data_dir = Some(PathBuf::from(next_value(&mut args, "--data-dir")?));
            }
            "--account" => account = next_value(&mut args, "--account")?,
            "--print-url" => print_url = true,
            "-h" | "--help" => {
                return Ok(Args {
                    server,
                    store,
                    data_dir,
                    account,
                    print_url,
                    command: Subcommand::Help,
                });
            }
            other if other.starts_with('-') => {
                return Err(anyhow!("unknown option {other}"));
            }
            other => positionals.push(other.to_owned()),
        }
    }

    let command = match positionals.first().map(String::as_str) {
        Some("sign-in") => {
            let handle = positionals
                .get(1)
                .ok_or_else(|| anyhow!("sign-in needs a handle"))?;
            if positionals.len() > 2 {
                return Err(anyhow!("sign-in takes one handle"));
            }
            Subcommand::SignIn(handle.clone())
        }
        Some("sync") => Subcommand::Sync,
        Some("counts") => Subcommand::Counts,
        Some("sign-out") => Subcommand::SignOut,
        Some(other) => return Err(anyhow!("unknown command {other}")),
        None => return Err(anyhow!("a command is needed; try --help")),
    };
    Ok(Args {
        server,
        store,
        data_dir,
        account,
        print_url,
        command,
    })
}

fn next_value<I: Iterator<Item = String>>(args: &mut I, option: &str) -> anyhow::Result<String> {
    args.next().ok_or_else(|| anyhow!("{option} needs a value"))
}

fn accounts_dir(args: &Args) -> anyhow::Result<PathBuf> {
    match &args.data_dir {
        Some(dir) => Ok(dir.join("narwhal").join("accounts")),
        None => Ok(dirs::data_dir()
            .ok_or_else(|| anyhow!("no data directory; pass --data-dir"))?
            .join("narwhal")
            .join("accounts")),
    }
}

fn setup(args: &Args) -> anyhow::Result<(SignIn, Arc<dyn Storage>, PathBuf)> {
    let server = args
        .server
        .clone()
        .ok_or_else(|| anyhow!("set --server or MAIL_SERVER_URL"))?;
    let accounts = accounts_dir(args)?;
    let storage: Arc<dyn Storage> = match args.store {
        StoreKind::Keyring => Arc::new(KeyringStorage::new()),
        StoreKind::File => Arc::new(FileStorage::new(&accounts)),
    };
    let sign_in = SignIn::new(server, Arc::clone(&storage))?;
    Ok((sign_in, storage, accounts))
}

fn restored(args: &Args) -> anyhow::Result<(SignIn, SignedIn, PathBuf)> {
    let (sign_in, _storage, accounts) = setup(args)?;
    let signed = sign_in
        .restore(&args.account)?
        .ok_or_else(|| anyhow!("not signed in; run `mailsync sign-in <handle>` first"))?;
    Ok((sign_in, signed, accounts))
}

async fn sign_in(args: &Args, handle: &str) -> anyhow::Result<()> {
    let (sign_in, _storage, _accounts) = setup(args)?;
    let print_url = args.print_url;
    let signed = sign_in
        .sign_in(&args.account, handle, move |authorize| {
            open_url(&authorize.url, print_url)
        })
        .await
        .context("signing in")?;
    println!("Signed in as {}.", signed.did);
    Ok(())
}

async fn sync(args: &Args) -> anyhow::Result<()> {
    let (sign_in, signed, accounts) = restored(args)?;
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .context("building the HTTP client")?;
    let host = mailsync::space_host(&signed.did, &http)
        .await
        .context("finding the space host")?;
    let settings = mailsync::Settings::new(signed.did, host.url, host.kem, accounts);
    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    let mut worker =
        mailsync::Worker::open(Arc::new(sign_in), settings, events).context("opening the store")?;
    let outcome = worker.sync().await?;
    while let Ok(event) = received.try_recv() {
        match event {
            mailsync::Event::Error(error) => eprintln!("warning: {error}"),
            mailsync::Event::SignInNeeded => eprintln!("warning: sign in again"),
            _ => {}
        }
    }
    let counts = outcome.counts;
    println!(
        "Synced at {} ({}): {} records, {} folders, {} messages ({} live), \
         {} bodies stored, {} queued.",
        outcome.rev,
        if outcome.full { "full" } else { "incremental" },
        counts.records,
        counts.folders,
        counts.messages,
        counts.live_messages,
        counts.blobs,
        counts.queued,
    );
    Ok(())
}

async fn counts(args: &Args) -> anyhow::Result<()> {
    let (_sign_in, signed, accounts) = restored(args)?;
    let cache = mailcache::Cache::open(accounts.join(&signed.did), &signed.did)
        .context("opening the store")?;
    let counts = cache.counts().context("reading the store")?;
    let connection = rusqlite::Connection::open_with_flags(
        cache.dir().join("state.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .context("reading the records")?;
    let mut statement = connection
        .prepare("SELECT collection, COUNT(*) FROM records GROUP BY collection ORDER BY collection")
        .context("reading the records")?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .context("reading the records")?;
    for row in rows {
        let (collection, count) = row.context("reading the records")?;
        println!("{collection}: {count}");
    }
    println!("records: {}", counts.records);
    println!("folders: {}", counts.folders);
    println!(
        "messages: {} ({} live)",
        counts.messages, counts.live_messages
    );
    println!("problems: {}", counts.problems);
    println!("bodies stored: {}", counts.blobs);
    println!("bodies queued: {}", counts.queued);
    Ok(())
}

fn sign_out(args: &Args) -> anyhow::Result<()> {
    let (sign_in, storage, accounts) = setup(args)?;
    let record = storage.load(&args.account)?;
    sign_in.sign_out(&args.account)?;
    if let Some(record) = record
        && let Err(error) = std::fs::remove_dir_all(accounts.join(&record.did))
        && error.kind() != std::io::ErrorKind::NotFound
    {
        return Err(anyhow!(
            "the account's local store could not be removed: {error}"
        ));
    }
    println!("Signed out.");
    Ok(())
}

fn open_url(url: &str, print: bool) -> signin::Result<()> {
    let headless = print || !has_display();
    if headless {
        show_url(url);
        return Ok(());
    }
    match launch(url) {
        Ok(()) => Ok(()),
        Err(_) => {
            show_url(url);
            Ok(())
        }
    }
}

fn show_url(url: &str) {
    println!("Open this URL to sign in:\n  {url}");
    println!("Waiting for the browser to return...");
}

fn has_display() -> bool {
    !cfg!(target_os = "linux")
        || std::env::var_os("DISPLAY").is_some()
        || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

fn launch(url: &str) -> std::io::Result<()> {
    let mut command;
    #[cfg(target_os = "macos")]
    {
        command = Command::new("open");
        command.arg(url);
    }
    #[cfg(target_os = "windows")]
    {
        command = Command::new("cmd");
        command.args(["/C", "start", "", url]);
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        command = Command::new("xdg-open");
        command.arg(url);
    }
    command.spawn().map(|_| ())
}
