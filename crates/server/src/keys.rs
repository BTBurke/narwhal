//! Keys derived from the server secret.
//!
//! Each key is SHA-256 over a versioned label and the secret, so one secret
//! file yields every key, and rotating one key means changing its label
//! (which ends what that key protected: the OAuth client key's public half is
//! in our client metadata; the storage key encrypts refresh tokens).

use atproto_identity::key::{KeyData, KeyType, to_public};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use sha2::{Digest, Sha256};

fn derive(secret: &[u8; 32], label: &str) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(label.as_bytes());
    hash.update([0]);
    hash.update(secret);
    hash.finalize().into()
}

/// The P-256 key our OAuth client signs its `private_key_jwt` assertions
/// with. Its public half is served at `/oauth/jwks.json`.
pub fn client_signing_key(secret: &[u8; 32]) -> anyhow::Result<KeyData> {
    // A 32-byte value is a valid P-256 scalar unless it is zero or at least
    // the group order, about 2^-32 likely; step a counter past those.
    for counter in 0u32.. {
        // The label is part of the key: changing it changes the client key.
        let label = format!("narwhal-server oauth client key v1/{counter}");
        let key = KeyData::new(KeyType::P256Private, derive(secret, &label).to_vec());
        if to_public(&key).is_ok() {
            return Ok(key);
        }
    }
    unreachable!()
}

/// Encrypts what the database must not hold in the clear (refresh tokens,
/// DPoP private keys). XChaCha20-Poly1305 with a random nonce; the associated
/// data binds a ciphertext to the row it was written for, so it can't be
/// moved to another.
#[derive(Clone)]
pub struct Sealer(XChaCha20Poly1305);

impl Sealer {
    pub fn new(secret: &[u8; 32]) -> Sealer {
        // The label is part of the key: changing it makes every value
        // already sealed unreadable.
        Sealer(XChaCha20Poly1305::new(
            &derive(secret, "narwhal-server storage key v1").into(),
        ))
    }

    pub fn seal(&self, context: &str, plaintext: &[u8]) -> anyhow::Result<Vec<u8>> {
        let mut nonce = [0u8; 24];
        getrandom::fill(&mut nonce).map_err(|e| anyhow::anyhow!("random: {e}"))?;
        let ciphertext = self
            .0
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: plaintext,
                    aad: context.as_bytes(),
                },
            )
            .map_err(|_| anyhow::anyhow!("encrypt"))?;
        Ok([nonce.as_slice(), &ciphertext].concat())
    }

    pub fn open(&self, context: &str, sealed: &[u8]) -> anyhow::Result<Vec<u8>> {
        anyhow::ensure!(sealed.len() > 24, "sealed value too short");
        let (nonce, ciphertext) = sealed.split_at(24);
        let nonce = XNonce::try_from(nonce).map_err(|_| anyhow::anyhow!("bad nonce"))?;
        self.0
            .decrypt(
                &nonce,
                Payload {
                    msg: ciphertext,
                    aad: context.as_bytes(),
                },
            )
            .map_err(|_| anyhow::anyhow!("sealed value doesn't open (wrong secret or wrong row)"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_key_is_stable_per_secret() {
        let a = client_signing_key(&[1; 32]).unwrap();
        assert_eq!(a.bytes(), client_signing_key(&[1; 32]).unwrap().bytes());
        assert_ne!(a.bytes(), client_signing_key(&[2; 32]).unwrap().bytes());
    }

    #[test]
    fn sealed_values_open_only_in_their_row() {
        let sealer = Sealer::new(&[3; 32]);
        let sealed = sealer.seal("session:a", b"refresh-token").unwrap();
        assert_eq!(sealer.open("session:a", &sealed).unwrap(), b"refresh-token");
        assert!(sealer.open("session:b", &sealed).is_err());
        assert!(Sealer::new(&[4; 32]).open("session:a", &sealed).is_err());
    }
}
