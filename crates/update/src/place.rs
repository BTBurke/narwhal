//! The installed app, and putting a new one in its place.
//!
//! A new version is downloaded and unpacked in a hidden folder beside the
//! installed one, so the last step is a rename on one filesystem. Until then
//! nothing installed has changed.

use std::fs;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use ring::digest;
use semver::Version;
use tracing::info;
#[cfg(not(windows))]
use tracing::warn;

use crate::{Error, Release, Result, Source, during};

const STAGING: &str = ".narwhal-update-";

/// What gets replaced: the binary on Linux and Windows, `Narwhal.app` on
/// macOS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    path: PathBuf,
}

impl Place {
    /// The app running from `exe`, if it can be replaced. Ask at launch: once
    /// the file is replaced, Linux no longer knows its path.
    pub fn of(exe: &Path) -> Result<Self> {
        let path = if cfg!(target_os = "macos") {
            // Narwhal.app/Contents/MacOS/narwhal
            exe.ancestors()
                .nth(3)
                .filter(|app| app.extension().is_some_and(|ext| ext == "app"))
                .ok_or_else(|| Error::new("Narwhal isn’t running from its app"))?
        } else {
            exe
        };
        let place = Self {
            path: path.to_owned(),
        };
        // Permissions, read-only disks (a mounted .dmg, the Nix store): only
        // trying says for sure.
        let probe = place.staging_dir();
        fs::create_dir(&probe).map_err(|error| {
            Error::new(format!(
                "Narwhal can’t replace itself in {} ({error})",
                place.parent().display()
            ))
        })?;
        let _ = fs::remove_dir(&probe);
        Ok(place)
    }

    /// Clear what earlier updates left: the replaced binary on Windows (it
    /// can't be deleted while it runs), and downloads a crash cut short.
    pub fn tidy(&self) {
        let _ = fs::remove_file(self.replaced());
        let Ok(entries) = fs::read_dir(self.parent()) else {
            return;
        };
        for entry in entries.flatten() {
            let old = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|at| SystemTime::now().duration_since(at).ok())
                .is_some_and(|age| age > Duration::from_secs(24 * 60 * 60));
            if old && entry.file_name().to_string_lossy().starts_with(STAGING) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }

    fn parent(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("."))
    }

    fn staging_dir(&self) -> PathBuf {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        self.parent()
            .join(format!("{STAGING}{}", now.as_nanos() as u64))
    }

    /// Where Windows keeps the running binary while a new one takes its name.
    fn replaced(&self) -> PathBuf {
        self.path.with_extension("old.exe")
    }

    /// Download `release`, check it, unpack it and see that it runs.
    /// `progress` gets the bytes so far; returning `false` stops.
    pub fn stage(
        &self,
        source: &Source,
        release: &Release,
        progress: impl FnMut(u64) -> bool,
    ) -> Result<Staged> {
        let dir = self.staging_dir();
        fs::create_dir(&dir).map_err(during("could not make room for the download"))?;
        // From here on, dropping it deletes the folder.
        let mut staged = Staged {
            place: self.clone(),
            new: PathBuf::new(),
            dir,
            version: release.version.clone(),
        };
        let file = release.file()?;
        let archive = staged.dir.join(&file.name);
        let path = format!("v{}/{}", release.version, file.name);
        download(source, &path, file, &archive, progress)?;
        staged.new = unpack(&archive, &staged.dir)?;
        let _ = fs::remove_file(&archive);
        staged.check_it_runs()?;
        info!(version = %release.version, "the update is ready");
        Ok(staged)
    }
}

/// A checked new version beside the installed one. Dropping it deletes it.
#[derive(Debug)]
pub struct Staged {
    place: Place,
    dir: PathBuf,
    /// The new binary or `.app`, in `dir`.
    new: PathBuf,
    version: Version,
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Staged {
    /// Put the new version in place. Returns what to start. On an error the
    /// old version is still installed.
    pub fn install(self) -> Result<PathBuf> {
        let path = self.place.path.clone();
        self.swap()
            .map_err(during("could not replace the installed version"))?;
        info!(version = %self.version, "the update is installed");
        #[cfg(target_os = "linux")]
        self.refresh_menu();
        Ok(path)
    }

    /// An update that can't start here (say it needs a newer system) must not
    /// replace one that does.
    fn check_it_runs(&self) -> Result<()> {
        let binary = if cfg!(target_os = "macos") {
            self.new.join("Contents/MacOS/narwhal")
        } else {
            self.new.clone()
        };
        let said = output(Command::new(binary).arg("--version"), 30)
            .map_err(|error| Error::new(format!("the new version doesn’t run here: {error}")))?;
        let version = said
            .trim()
            .strip_prefix("narwhal ")
            .and_then(|version| Version::parse(version).ok());
        if !version.is_some_and(|v| v.cmp_precedence(&self.version).is_eq()) {
            return Err(Error::new("the download is not the version it should be"));
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn swap(&self) -> std::io::Result<()> {
        fs::File::open(&self.new)?.sync_all()?;
        fs::rename(&self.new, &self.place.path)
    }

    /// The icon and the app menu entry, when this is where our installer puts
    /// the app. Not worth failing over.
    #[cfg(target_os = "linux")]
    fn refresh_menu(&self) {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        if home.is_none_or(|home| self.place.path != home.join(".local/bin/narwhal")) {
            return;
        }
        let Some(installer) = self.new.parent().map(|dir| dir.join("install.sh")) else {
            return;
        };
        if let Err(error) = output(Command::new(installer).arg("--menu-only"), 30) {
            warn!(error = %error, "the app menu entry could not be refreshed");
        }
    }

    /// Exchange the two apps in one step; the old one is then in `dir`.
    #[cfg(target_os = "macos")]
    fn swap(&self) -> std::io::Result<()> {
        use std::os::unix::ffi::OsStrExt as _;
        let c = |path: &Path| std::ffi::CString::new(path.as_os_str().as_bytes());
        let (new, installed) = (c(&self.new)?, c(&self.place.path)?);
        // SAFETY: both are NUL-terminated paths that outlive the call.
        let result =
            unsafe { libc::renamex_np(new.as_ptr(), installed.as_ptr(), libc::RENAME_SWAP) };
        if result == 0 {
            return Ok(());
        }
        Err(std::io::Error::last_os_error())
    }

    /// Windows lets a running binary be renamed, not replaced.
    #[cfg(windows)]
    fn swap(&self) -> std::io::Result<()> {
        let old = self.place.replaced();
        let _ = fs::remove_file(&old);
        fs::rename(&self.place.path, &old)?;
        fs::rename(&self.new, &self.place.path).inspect_err(|_| {
            let _ = fs::rename(&old, &self.place.path);
        })
    }
}

fn download(
    source: &Source,
    path: &str,
    file: &crate::File,
    to: &Path,
    mut progress: impl FnMut(u64) -> bool,
) -> Result<()> {
    let failed = during("the download stopped");
    let mut response = source.get(path)?;
    let mut out = fs::File::create(to).map_err(during("could not save the download"))?;
    let mut hash = digest::Context::new(&digest::SHA256);
    let mut buffer = vec![0; 64 * 1024];
    let mut got = 0;
    loop {
        let n = response.read(&mut buffer).map_err(&failed)?;
        if n == 0 {
            break;
        }
        got += n as u64;
        if got > file.size {
            return Err(Error::new("the download is longer than it should be"));
        }
        hash.update(&buffer[..n]);
        out.write_all(&buffer[..n])
            .map_err(during("could not save the download"))?;
        if !progress(got) {
            return Err(Error::new("cancelled"));
        }
    }
    let sum: String = hash
        .finish()
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if got != file.size || sum != file.sha256 {
        return Err(Error::new("the download is damaged"));
    }
    Ok(())
}

/// Unpack a release's package into `dir`; returns the new binary or `.app`.
/// The system's own tools do it: every supported system has them.
#[cfg(not(target_os = "macos"))]
fn unpack(archive: &Path, dir: &Path) -> Result<PathBuf> {
    // Windows' tar reads zip files too.
    let (tar, binary) = if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        (Path::new(&root).join(r"System32\tar.exe"), "narwhal.exe")
    } else {
        (PathBuf::from("tar"), "narwhal")
    };
    output(
        Command::new(tar).arg("-xf").arg(archive).arg("-C").arg(dir),
        120,
    )
    .map_err(during("could not unpack the download"))?;
    fs::read_dir(dir)
        .map_err(during("could not unpack the download"))?
        .flatten()
        .map(|entry| entry.path().join(binary))
        .find(|path| path.is_file())
        .ok_or_else(|| Error::new("the download has no app in it"))
}

#[cfg(target_os = "macos")]
fn unpack(archive: &Path, dir: &Path) -> Result<PathBuf> {
    let failed = during("could not unpack the download");
    let (mount, app) = (dir.join("mount"), dir.join("Narwhal.app"));
    output(
        Command::new("/usr/bin/hdiutil")
            .args(["attach", "-nobrowse", "-readonly", "-quiet", "-mountpoint"])
            .args([&mount, archive]),
        120,
    )
    .map_err(&failed)?;
    let copied = output(
        Command::new("/usr/bin/ditto").args([&mount.join("Narwhal.app"), &app]),
        120,
    );
    let detached = output(
        Command::new("/usr/bin/hdiutil")
            .args(["detach", "-quiet"])
            .arg(&mount),
        60,
    );
    if let Err(error) = detached {
        warn!(error = %error, "the download could not be unmounted");
    }
    copied.map_err(&failed)?;
    // The release's signature already says it is ours; this is that the copy
    // is whole, since macOS won't start a bundle with a broken seal.
    output(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(&app),
        60,
    )
    .map_err(&failed)?;
    Ok(app)
}

/// Run a command that ends by itself within `seconds`; returns its output.
fn output(command: &mut Command, seconds: u64) -> std::result::Result<String, String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| error.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let status = loop {
        match child.try_wait().map_err(|error| error.to_string())? {
            Some(status) => break status,
            None if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("it took too long".into());
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    if !status.success() {
        return Err(status.to_string());
    }
    let mut said = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout.read_to_string(&mut said);
    }
    Ok(said)
}
