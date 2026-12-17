//! A whole update against a local server: check, download, unpack, replace.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::collections::HashMap;
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair as _};
use update::{Place, PublicKey, Source, Version};

const NAME: &str = "narwhal-0.2.0-linux-x86_64";

struct World {
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    key: EcdsaKeyPair,
    changelog: &'static str,
    source: Source,
    /// Where the old version is installed.
    bin: tempfile::TempDir,
}

fn script(version: &str) -> String {
    format!("#!/bin/sh\necho narwhal {version}\n")
}

/// A release's tarball whose binary says it is `version`.
fn tarball(version: &str) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let inner = dir.path().join(NAME);
    std::fs::create_dir(&inner).unwrap();
    let binary = inner.join("narwhal");
    std::fs::write(&binary, script(version)).unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    let made = Command::new("tar")
        .args(["-czf", "-", "-C"])
        .arg(dir.path())
        .arg(NAME)
        .output()
        .unwrap();
    assert!(made.status.success());
    made.stdout
}

impl World {
    fn new() -> Self {
        let files: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::default();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let served = files.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let Some(Ok(first)) = lines.next() else {
                    continue;
                };
                while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
                let path = first.split(' ').nth(1).unwrap().trim_start_matches('/');
                let body = served.lock().unwrap().get(path).cloned();
                let status = if body.is_some() {
                    "200 OK"
                } else {
                    "404 Not Found"
                };
                let body = body.unwrap_or_default();
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        let rng = SystemRandom::new();
        let alg = &ECDSA_P256_SHA256_ASN1_SIGNING;
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(alg, &rng).unwrap();
        let key = EcdsaKeyPair::from_pkcs8(alg, pkcs8.as_ref(), &rng).unwrap();
        let public = PublicKey::from_point(key.public_key().as_ref());
        let bin = tempfile::tempdir().unwrap();
        std::fs::write(bin.path().join("narwhal"), script("0.1.0")).unwrap();
        let world = Self {
            files,
            changelog: "https://example.com/0.2.0",
            source: Source::new(&base, public, "test").unwrap(),
            key,
            bin,
        };
        world.publish(tarball("0.2.0+abc"));
        world
    }

    fn put(&self, path: &str, bytes: impl Into<Vec<u8>>) {
        self.files.lock().unwrap().insert(path.into(), bytes.into());
    }

    fn publish(&self, package: Vec<u8>) {
        let sum: String = ring::digest::digest(&ring::digest::SHA256, &package)
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let json = format!(
            r#"{{"format":1,"version":"0.2.0","minimum":"0.1.0","changelog":"{}","files":
               {{"linux-x86_64":{{"name":"{NAME}.tar.gz","size":{},"sha256":"{sum}"}}}}}}"#,
            self.changelog,
            package.len()
        );
        let signature = self
            .key
            .sign(&SystemRandom::new(), json.as_bytes())
            .unwrap();
        self.put("LATEST", "v0.2.0\n");
        self.put("v0.2.0/release.json", json);
        self.put("v0.2.0/release.json.sig", signature.as_ref());
        self.put(&format!("v0.2.0/{NAME}.tar.gz"), package);
    }

    fn installed(&self) -> PathBuf {
        self.bin.path().join("narwhal")
    }

    /// The old version is untouched and nothing is left beside it.
    fn assert_unchanged(&self) {
        let text = std::fs::read_to_string(self.installed()).unwrap();
        assert_eq!(text, script("0.1.0"));
        assert_eq!(entries(self.bin.path()), ["narwhal"]);
    }

    fn stage(&self) -> update::Result<update::Staged> {
        let release = self.source.newest()?;
        Place::of(&self.installed())?.stage(&self.source, &release, |_| true)
    }
}

fn entries(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect()
}

#[test]
fn an_update_replaces_the_binary() {
    let world = World::new();
    let release = world.source.newest().unwrap();
    assert!(release.is_newer_than(&Version::new(0, 1, 0)));
    let mut seen = 0;
    let staged = Place::of(&world.installed())
        .unwrap()
        .stage(&world.source, &release, |got| {
            seen = got;
            true
        })
        .unwrap();
    assert_eq!(seen, release.file().unwrap().size);
    // Nothing changes until it is installed.
    let before = std::fs::read_to_string(world.installed()).unwrap();
    assert_eq!(before, script("0.1.0"));

    assert_eq!(staged.install().unwrap(), world.installed());
    let after = Command::new(world.installed()).output().unwrap();
    assert_eq!(after.stdout, b"narwhal 0.2.0+abc\n");
    assert_eq!(entries(world.bin.path()), ["narwhal"]);
}

#[test]
fn only_a_web_page_can_be_the_changelog() {
    let mut world = World::new();
    let changelog = world.source.newest().unwrap().changelog;
    assert_eq!(changelog.as_deref(), Some("https://example.com/0.2.0"));
    world.changelog = "file:///etc/passwd";
    world.publish(Vec::new());
    assert_eq!(world.source.newest().unwrap().changelog, None);
}

#[test]
fn a_staged_update_that_is_not_wanted_goes_away() {
    let world = World::new();
    drop(world.stage().unwrap());
    world.assert_unchanged();
}

#[test]
fn cancelling_stops_the_download() {
    let world = World::new();
    let release = world.source.newest().unwrap();
    let place = Place::of(&world.installed()).unwrap();
    assert!(place.stage(&world.source, &release, |_| false).is_err());
    world.assert_unchanged();
}

#[test]
fn a_changed_download_is_refused() {
    let world = World::new();
    let path = format!("v0.2.0/{NAME}.tar.gz");
    let mut bytes = world.files.lock().unwrap()[&path].clone();
    bytes[20] ^= 1;
    world.put(&path, bytes.clone());
    assert!(world.stage().is_err());
    bytes[20] ^= 1;
    bytes.push(0);
    world.put(&path, bytes);
    assert!(world.stage().is_err());
    world.assert_unchanged();
}

#[test]
fn a_version_that_does_not_start_is_refused() {
    let world = World::new();
    world.publish(tarball("0.1.9"));
    assert!(world.stage().is_err());
    world.assert_unchanged();
}

#[test]
fn a_signed_release_can_not_pass_for_another() {
    let world = World::new();
    for file in ["release.json", "release.json.sig"] {
        let bytes = world.files.lock().unwrap()[&format!("v0.2.0/{file}")].clone();
        world.put(&format!("v0.3.0/{file}"), bytes);
    }
    world.put("LATEST", "v0.3.0");
    assert!(world.source.newest().is_err());
    world.put("LATEST", "../../etc");
    assert!(world.source.newest().is_err());
}

#[test]
fn a_release_is_kept_for_the_next_launch() {
    let world = World::new();
    let dir = tempfile::tempdir().unwrap();
    world.source.newest().unwrap().save(dir.path()).unwrap();
    let key = PublicKey::from_point(world.key.public_key().as_ref());
    let kept = update::Release::load(dir.path(), &key).unwrap();
    assert_eq!(kept.version, Version::new(0, 2, 0));
    std::fs::write(dir.path().join("release.json"), "{}").unwrap();
    assert!(update::Release::load(dir.path(), &key).is_none());
}

#[test]
fn a_read_only_folder_can_not_be_updated() {
    let world = World::new();
    let dir = world.bin.path();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    assert!(Place::of(&world.installed()).is_err());
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
}
