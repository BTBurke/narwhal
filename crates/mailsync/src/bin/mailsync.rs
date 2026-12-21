//! `mailsync`: the development and live-check CLI for the sync worker.
//!
//! It never prints a token, key or body. Events and counts carry counts, revs,
//! CIDs and short reasons only (`docs/local-store.md`, "Privacy"). The one
//! exception is `list`, which prints subjects and folder names: that is the
//! user's own mail, on their own terminal, and never a log.
//!
//! ```text
//! mailsync sign-in someone.example [--print-url]
//! mailsync sync
//! mailsync watch
//! mailsync counts
//! mailsync list [FOLDER]
//! mailsync pending
//! mailsync seen|unseen|star|unstar LOGICAL_ID
//! mailsync move LOGICAL_ID FOLDER
//! mailsync delete LOGICAL_ID
//! mailsync sign-out
//! mailsync forget-computer
//! ```
//!
//! Common options: `--installs DOMAIN` (or `NARWHAL_INSTALLS`; default
//! `narwhal.at`), `--store keyring|file`
//! (or `MAIL_SIGNIN_STORE`), `--home DIR` (or `NARWHAL_HOME`), `--account NAME`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

use anyhow::{Context, anyhow};
use mailsync::{Event, Settings, Worker};
use signin::{FileStorage, KeyringStorage, SignIn, SignedIn, Storage};

const DEFAULT_ACCOUNT: &str = "default";
const DEFAULT_INSTALLS: &str = "narwhal.at";

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("mailsync: {error:#}");
        std::process::exit(1);
    }
}

async fn run() -> anyhow::Result<()> {
    let args = parse(std::env::args().skip(1))?;
    if let Err(error) = applog::init(applog::Options {
        debug: args.debug,
        file: args.log.clone(),
        stderr: true,
    }) {
        eprintln!("mailsync: could not start logging: {error}");
    }
    match args.command.clone() {
        Subcommand::Help => {
            print!("{USAGE}");
            Ok(())
        }
        Subcommand::SignIn(handle) => sign_in(&args, &handle).await,
        Subcommand::Sync => sync(&args).await,
        Subcommand::Watch => watch(&args).await,
        Subcommand::Counts => counts(&args).await,
        Subcommand::List { folder } => list(&args, folder.as_deref()),
        Subcommand::Pending => pending(&args),
        Subcommand::Seen(logical) => {
            write(&args, &logical, comail::Change::keyword("$seen", true)).await
        }
        Subcommand::Unseen(logical) => {
            write(&args, &logical, comail::Change::keyword("$seen", false)).await
        }
        Subcommand::Star(logical) => {
            write(&args, &logical, comail::Change::keyword("$flagged", true)).await
        }
        Subcommand::Unstar(logical) => {
            write(&args, &logical, comail::Change::keyword("$flagged", false)).await
        }
        Subcommand::Delete(logical) => write(&args, &logical, comail::Change::delete()).await,
        Subcommand::Move { logical, folder } => move_message(&args, &logical, &folder).await,
        Subcommand::SignOut => sign_out(&args).await,
        Subcommand::ForgetComputer => forget_computer(&args).await,
    }
}

#[derive(Debug, Clone)]
struct Args {
    installs: String,
    store: Option<StoreKind>,
    home: Option<places::Home>,
    account: String,
    print_url: bool,
    debug: bool,
    log: Option<PathBuf>,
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
    Watch,
    Counts,
    List { folder: Option<String> },
    Pending,
    Seen(String),
    Unseen(String),
    Star(String),
    Unstar(String),
    Move { logical: String, folder: String },
    Delete(String),
    SignOut,
    ForgetComputer,
    Help,
}

const USAGE: &str = "\
mailsync: sync a signed-in account's mailbox to the local store

Usage:
  mailsync [OPTIONS] sign-in <handle>
  mailsync [OPTIONS] sync
  mailsync [OPTIONS] watch
  mailsync [OPTIONS] counts
  mailsync [OPTIONS] list [folder]
  mailsync [OPTIONS] pending
  mailsync [OPTIONS] seen|unseen|star|unstar <logical id>
  mailsync [OPTIONS] move <logical id> <folder name or id>
  mailsync [OPTIONS] delete <logical id>
  mailsync [OPTIONS] sign-out
  mailsync [OPTIONS] forget-computer   Remove this install from the install
                                       service and delete its key and sessions

Options:
  --installs DOMAIN         The install service (or NARWHAL_INSTALLS;
                            default narwhal.at)
  --store keyring|file      Where the session lives (or MAIL_SIGNIN_STORE).
                            `file` writes a 0600 JSON file under the accounts
                            directory: the default for a home of its own
                            (--home, NARWHAL_HOME, a debug build), else keyring
  --home DIR                Keep all state under DIR (or NARWHAL_HOME; a debug
                            build defaults to the checkout's .dev-home)
  --account NAME            The stored account key (default: `default`)
  --print-url               For sign-in: print the URL instead of opening it
  --debug                   Log our crates at debug to stderr (or MAIL_DEBUG=1)
  --log FILE                Also append the log to FILE (rotated at start)
  -h, --help                This text
";

fn parse<I: Iterator<Item = String>>(mut args: I) -> anyhow::Result<Args> {
    let mut installs = std::env::var("NARWHAL_INSTALLS")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_INSTALLS.into());
    let mut store = match std::env::var("MAIL_SIGNIN_STORE") {
        Ok(value) if value.eq_ignore_ascii_case("file") => Some(StoreKind::File),
        Ok(value) if value.eq_ignore_ascii_case("keyring") => Some(StoreKind::Keyring),
        Ok(value) if value.is_empty() => None,
        Ok(_) => return Err(anyhow!("MAIL_SIGNIN_STORE must be `keyring` or `file`")),
        Err(_) => None,
    };
    let mut home = None;
    let mut account = std::env::var("MAIL_ACCOUNT").unwrap_or_else(|_| DEFAULT_ACCOUNT.into());
    let mut print_url = false;
    let mut debug = debug_from_env();
    let mut log = None;
    let mut positionals = Vec::new();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--installs" => {
                installs = next_value(&mut args, "--installs")?;
            }
            "--store" => {
                let value = next_value(&mut args, "--store")?;
                store = match value.to_ascii_lowercase().as_str() {
                    "file" => Some(StoreKind::File),
                    "keyring" => Some(StoreKind::Keyring),
                    _ => return Err(anyhow!("--store must be `keyring` or `file`")),
                };
            }
            "--home" => {
                let dir = std::path::absolute(next_value(&mut args, "--home")?)?;
                home = Some(places::Home::under(dir, places::Kind::Override));
            }
            "--account" => account = next_value(&mut args, "--account")?,
            "--print-url" => print_url = true,
            "--debug" => debug = true,
            "--log" => log = Some(PathBuf::from(next_value(&mut args, "--log")?)),
            "-h" | "--help" => {
                return Ok(Args {
                    installs,
                    store,
                    home,
                    account,
                    print_url,
                    debug,
                    log,
                    command: Subcommand::Help,
                });
            }
            other if other.starts_with('-') => {
                return Err(anyhow!("unknown option {other}"));
            }
            other => positionals.push(other.to_owned()),
        }
    }

    let one = |what: &str| {
        positionals
            .get(1)
            .cloned()
            .ok_or_else(|| anyhow!("{what} needs a logical message id"))
    };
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
        Some("watch") => Subcommand::Watch,
        Some("counts") => Subcommand::Counts,
        Some("list") => Subcommand::List {
            folder: positionals.get(1).cloned(),
        },
        Some("pending") => Subcommand::Pending,
        Some("seen") => Subcommand::Seen(one("seen")?),
        Some("unseen") => Subcommand::Unseen(one("unseen")?),
        Some("star") => Subcommand::Star(one("star")?),
        Some("unstar") => Subcommand::Unstar(one("unstar")?),
        Some("delete") => Subcommand::Delete(one("delete")?),
        Some("move") => Subcommand::Move {
            logical: one("move")?,
            folder: positionals
                .get(2)
                .cloned()
                .ok_or_else(|| anyhow!("move needs a logical id and a folder"))?,
        },
        Some("sign-out") => Subcommand::SignOut,
        Some("forget-computer") => Subcommand::ForgetComputer,
        Some(other) => return Err(anyhow!("unknown command {other}")),
        None => return Err(anyhow!("a command is needed; try --help")),
    };
    Ok(Args {
        installs,
        store,
        home,
        account,
        print_url,
        debug,
        log,
        command,
    })
}

fn debug_from_env() -> bool {
    std::env::var("MAIL_DEBUG").is_ok_and(|value| {
        !value.is_empty() && value != "0" && !value.eq_ignore_ascii_case("false")
    })
}

fn next_value<I: Iterator<Item = String>>(args: &mut I, option: &str) -> anyhow::Result<String> {
    args.next().ok_or_else(|| anyhow!("{option} needs a value"))
}

/// `--home`, else [`places::home`].
fn home(args: &Args) -> anyhow::Result<&places::Home> {
    match &args.home {
        Some(home) => Ok(home),
        None => places::home().ok_or_else(|| anyhow!("no data directory; pass --home")),
    }
}

fn setup(args: &Args) -> anyhow::Result<(SignIn, Arc<dyn Storage>, PathBuf)> {
    let home = home(args)?;
    let accounts = home.accounts();
    let store = args.store.unwrap_or(if home.secrets_in_files() {
        StoreKind::File
    } else {
        StoreKind::Keyring
    });
    let storage: Arc<dyn Storage> = match store {
        StoreKind::Keyring => Arc::new(KeyringStorage::new(home.data().join("keyring.json"))),
        StoreKind::File => Arc::new(FileStorage::new(&accounts)),
    };
    let sign_in = SignIn::new(&args.installs, Arc::clone(&storage))?;
    Ok((sign_in, storage, accounts))
}

fn restored(args: &Args) -> anyhow::Result<(SignIn, SignedIn, PathBuf)> {
    let (sign_in, _storage, accounts) = setup(args)?;
    let signed = sign_in
        .restore(&args.account)?
        .ok_or_else(|| anyhow!("not signed in; run `mailsync sign-in <handle>` first"))?;
    Ok((sign_in, signed, accounts))
}

fn open_cache(args: &Args) -> anyhow::Result<(mailcache::Cache, SignedIn)> {
    let (_sign_in, signed, accounts) = restored(args)?;
    let cache = mailcache::Cache::open(accounts.join(&signed.did), &signed.did)
        .context("opening the store")?;
    Ok((cache, signed))
}

async fn sign_in(args: &Args, handle: &str) -> anyhow::Result<()> {
    let (sign_in, _storage, _accounts) = setup(args)?;
    let print_url = args.print_url;
    tracing::info!(handle = %handle, "sign-in started");
    let signed = sign_in
        .sign_in(
            &args.account,
            handle,
            |step| tracing::debug!(?step, "sign-in step"),
            move |authorize| open_url(&authorize.url, print_url),
        )
        .await
        .context("signing in")?;
    tracing::info!(did = %signed.did, "signed in");
    println!("Signed in as {}.", signed.did);
    Ok(())
}

/// A ready worker, its events and the session it runs on.
struct Running {
    worker: Worker,
    events: tokio::sync::mpsc::UnboundedReceiver<Event>,
    sign_in: Arc<SignIn>,
}

async fn running(args: &Args) -> anyhow::Result<Running> {
    let (sign_in, signed, accounts) = restored(args)?;
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .context("building the HTTP client")?;
    let host = mailsync::space_host(&signed.did, &http)
        .await
        .context("finding the space host")?;
    let settings = Settings::new(signed.did, host.url, host.kem, accounts);
    let (events, received) = tokio::sync::mpsc::unbounded_channel();
    let sign_in = Arc::new(sign_in);
    let worker =
        Worker::open(Arc::clone(&sign_in), settings, events).context("opening the store")?;
    Ok(Running {
        worker,
        events: received,
        sign_in,
    })
}

async fn sync(args: &Args) -> anyhow::Result<()> {
    let mut running = running(args).await?;
    let outcome = running.worker.sync().await?;
    drain(&mut running.events);
    let counts = outcome.counts;
    println!(
        "Synced at {} ({}): {} records, {} folders, {} messages ({} live), \
         {} bodies stored, {} queued, {} pending writes.",
        outcome.rev,
        if outcome.full { "full" } else { "incremental" },
        counts.records,
        counts.folders,
        counts.messages,
        counts.live_messages,
        counts.blobs,
        counts.queued,
        counts.pending,
    );
    Ok(())
}

/// Run the worker with live notices until Ctrl-C, printing every event.
async fn watch(args: &Args) -> anyhow::Result<()> {
    let running = running(args).await?;
    let notices = running.sign_in.notices().context("opening live updates")?;
    let worker = running.worker;
    let mut events = running.events;
    let task = tokio::spawn(worker.run(notices));
    println!("Watching for changes (Ctrl-C stops).");
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            event = events.recv() => match event {
                Some(event) => {
                    if let Some(line) = describe(&event) {
                        println!("{line}");
                    }
                }
                None => break,
            },
        }
    }
    task.abort();
    println!("Stopped.");
    Ok(())
}

async fn counts(args: &Args) -> anyhow::Result<()> {
    let (cache, _signed) = open_cache(args)?;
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
    println!("writes pending: {}", counts.pending);
    Ok(())
}

/// One folder's live messages, or every folder's. Logical id, folder,
/// keywords and subject: the user's own mail, on their own terminal.
fn list(args: &Args, folder: Option<&str>) -> anyhow::Result<()> {
    let (cache, _signed) = open_cache(args)?;
    let folders = cache.folders().context("reading the store")?;
    let selected = match folder {
        Some(wanted) => vec![resolve_folder(&cache, wanted)?],
        None => folders
            .iter()
            .filter(|folder| folder.live)
            .cloned()
            .collect(),
    };
    for folder in selected {
        for message in cache.messages_in(&folder.folder_id)? {
            println!(
                "{}  {}  [{}]  {}",
                message.logical_id,
                folder.name,
                message.keywords.join(","),
                message.subject.as_deref().unwrap_or("(no subject)"),
            );
        }
    }
    Ok(())
}

fn pending(args: &Args) -> anyhow::Result<()> {
    let (cache, _signed) = open_cache(args)?;
    let pending = cache.pending().context("reading the store")?;
    if pending.is_empty() {
        println!("No pending writes.");
        return Ok(());
    }
    for intent in pending {
        println!(
            "{}  {}  {}  attempts {}  {}{}",
            intent.operation_id,
            intent.logical_id,
            if intent.sent { "sent" } else { "queued" },
            intent.attempts,
            intent
                .last_error
                .as_deref()
                .map(|error| format!("last error: {error}"))
                .unwrap_or_default(),
            intent
                .corrects
                .as_deref()
                .map(|corrects| format!("  corrects {corrects}"))
                .unwrap_or_default(),
        );
    }
    Ok(())
}

/// Submit a change, push it, and say what became of it.
async fn write(args: &Args, logical_id: &str, change: comail::Change) -> anyhow::Result<()> {
    let mut running = running(args).await?;
    // Catch up first: the intent must be built on a verified view.
    running.worker.sync_records().await?;
    let operation_id = running.worker.submit(logical_id, &change)?;
    println!("Queued {operation_id}.");
    let outcome = push_and_report(&mut running, &operation_id).await?;
    println!("{logical_id}: {outcome}");
    Ok(())
}

async fn move_message(args: &Args, logical_id: &str, folder: &str) -> anyhow::Result<()> {
    let mut running = running(args).await?;
    running.worker.sync_records().await?;
    let target = resolve_folder(running.worker.cache(), folder)?;
    write_with(
        &mut running,
        logical_id,
        comail::Change::move_to(target.folder_id),
    )
    .await
}

async fn write_with(
    running: &mut Running,
    logical_id: &str,
    change: comail::Change,
) -> anyhow::Result<()> {
    let operation_id = running.worker.submit(logical_id, &change)?;
    println!("Queued {operation_id}.");
    let outcome = push_and_report(running, &operation_id).await?;
    println!("{logical_id}: {outcome}");
    Ok(())
}

/// Push until the intent is decided, then report it.
async fn push_and_report(running: &mut Running, operation_id: &str) -> anyhow::Result<String> {
    let failure = running.worker.push_pending().await.err();
    let mut outcome = None;
    while let Ok(event) = running.events.try_recv() {
        match event {
            Event::WriteConfirmed { operation_id: id } if id == operation_id => {
                outcome = Some("confirmed".to_owned());
            }
            Event::WriteRejected {
                operation_id: id,
                reason,
            } if id == operation_id => outcome = Some(format!("rejected: {reason}")),
            Event::WriteCorrected { operation_id: id } if id == operation_id => {
                outcome = Some("corrected (one corrective write was queued)".to_owned());
            }
            Event::Error(error) => eprintln!("warning: {error}"),
            _ => {}
        }
    }
    if let Some(outcome) = outcome {
        return Ok(outcome);
    }
    let still_pending = running
        .worker
        .cache()
        .pending()?
        .iter()
        .any(|intent| intent.operation_id == operation_id);
    Ok(match (still_pending, failure) {
        (true, Some(failure)) => format!("still pending ({failure}); it will be retried"),
        (true, None) => "still pending; it will be retried".to_owned(),
        (false, _) => "done".to_owned(),
    })
}

fn resolve_folder(cache: &mailcache::Cache, wanted: &str) -> anyhow::Result<mailcache::Folder> {
    let folders = cache.folders().context("reading the store")?;
    if let Some(folder) = folders
        .iter()
        .find(|folder| folder.live && folder.folder_id == wanted)
    {
        return Ok(folder.clone());
    }
    if let Some(folder) = folders
        .iter()
        .find(|folder| folder.live && folder.name.eq_ignore_ascii_case(wanted))
    {
        return Ok(folder.clone());
    }
    let names: Vec<&str> = folders
        .iter()
        .filter(|folder| folder.live)
        .map(|folder| folder.name.as_str())
        .collect();
    Err(anyhow!(
        "no live folder `{wanted}`; folders are: {}",
        names.join(", ")
    ))
}

fn describe(event: &Event) -> Option<String> {
    match event {
        Event::Connected => Some("websocket connected".to_owned()),
        Event::Disconnected => Some("websocket disconnected; polling".to_owned()),
        Event::SyncStarted => Some("sync started".to_owned()),
        Event::TransportFailed { reason, retry_in } => Some(format!(
            "transport failed: {reason} (retry in {} s)",
            retry_in.as_secs()
        )),
        Event::PendingChanged { pending } => Some(format!("{pending} pending writes")),
        Event::Synced { rev, counts, full } => Some(format!(
            "synced {rev} ({}): {} live messages, {} pending writes",
            if *full { "full" } else { "incremental" },
            counts.live_messages,
            counts.pending,
        )),
        Event::BodiesProgress { stored, queued } => {
            Some(format!("bodies: {stored} stored, {queued} queued"))
        }
        Event::BodyArrived { cid } => Some(format!("body {cid} arrived")),
        Event::Changed => Some("the view changed".to_owned()),
        Event::WriteConfirmed { operation_id } => Some(format!("write {operation_id} confirmed")),
        Event::WriteRejected {
            operation_id,
            reason,
        } => Some(format!("write {operation_id} rejected: {reason}")),
        Event::WriteCorrected { operation_id } => Some(format!("write {operation_id} corrected")),
        Event::SignInNeeded => Some("sign in again".to_owned()),
        Event::Fault(fault) => Some(format!("bug ({}): {}", fault.kind, fault.detail)),
        Event::Error(error) => Some(format!("warning: {error}")),
        _ => None,
    }
}

fn drain(events: &mut tokio::sync::mpsc::UnboundedReceiver<Event>) {
    while let Ok(event) = events.try_recv() {
        match event {
            Event::Error(error) => eprintln!("warning: {error}"),
            Event::SignInNeeded => eprintln!("warning: sign in again"),
            Event::Fault(fault) => eprintln!("bug ({}): {}", fault.kind, fault.detail),
            Event::WriteRejected {
                operation_id,
                reason,
            } => eprintln!("warning: write {operation_id} rejected: {reason}"),
            Event::TransportFailed { reason, retry_in } => eprintln!(
                "warning: transport failed: {reason} (retry in {} s)",
                retry_in.as_secs()
            ),
            _ => {}
        }
    }
}

async fn sign_out(args: &Args) -> anyhow::Result<()> {
    let (sign_in, _storage, accounts) = setup(args)?;
    tracing::info!("sign-out started");
    let signed = sign_in.restore(&args.account)?;
    sign_in.sign_out(&args.account).await?;
    if let Some(signed) = signed
        && let Err(error) = std::fs::remove_dir_all(accounts.join(&signed.did))
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::error!(error = %error, "the local store could not be removed");
        return Err(anyhow!(
            "the account's local store could not be removed: {error}"
        ));
    }
    tracing::info!("sign-out done");
    println!("Signed out.");
    Ok(())
}

/// Remove this install: every session ends, the key is forgotten, and the
/// next sign-in registers a new install. Local mail stays.
async fn forget_computer(args: &Args) -> anyhow::Result<()> {
    let (sign_in, _storage, _accounts) = setup(args)?;
    let host = sign_in.install_host();
    sign_in.forget_install().await?;
    match host {
        Some(host) => println!("Removed {host}."),
        None => println!("Nothing was registered."),
    }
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
