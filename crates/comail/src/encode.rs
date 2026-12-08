//! The byte encodings comail hashes. Which one a key uses matters: the same
//! fields in another encoding give another key.
//!
//! - [`Canonical`]: a domain string and a zero byte, then text and byte strings
//!   as an unsigned LEB128 length and the bytes, arrays as a LEB128 count and
//!   their items, integers as LEB128, booleans as one byte.
//! - [`joined`]: a domain string and a zero byte, then raw fields separated by
//!   zero bytes.
//! - [`BigEndian`]: a domain string and a zero byte, then fields as a 4-byte
//!   big-endian length and the bytes (submission records only).

use sha2::{Digest, Sha256};

pub(crate) fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// `sha256-` and 64 lowercase hex digits, comail's identifier shape.
pub(crate) fn sha256_id(digest: [u8; 32]) -> String {
    format!("sha256-{}", hex::encode(digest))
}

#[derive(Clone)]
pub(crate) struct Canonical(Vec<u8>);

impl Canonical {
    pub(crate) fn new(domain: &str) -> Self {
        let mut bytes = domain.as_bytes().to_vec();
        bytes.push(0);
        Self(bytes)
    }

    pub(crate) fn uint(&mut self, mut value: u64) -> &mut Self {
        loop {
            let low = (value & 0x7f) as u8;
            value >>= 7;
            if value == 0 {
                self.0.push(low);
                return self;
            }
            self.0.push(low | 0x80);
        }
    }

    pub(crate) fn bytes(&mut self, value: &[u8]) -> &mut Self {
        self.uint(value.len() as u64);
        self.0.extend_from_slice(value);
        self
    }

    pub(crate) fn str(&mut self, value: &str) -> &mut Self {
        self.bytes(value.as_bytes())
    }

    pub(crate) fn strs<S: AsRef<str>>(&mut self, values: &[S]) -> &mut Self {
        self.uint(values.len() as u64);
        for value in values {
            self.str(value.as_ref());
        }
        self
    }

    pub(crate) fn bool(&mut self, value: bool) -> &mut Self {
        self.0.push(u8::from(value));
        self
    }

    pub(crate) fn byte(&mut self, value: u8) -> &mut Self {
        self.0.push(value);
        self
    }

    pub(crate) fn hash(&self) -> [u8; 32] {
        sha256(&self.0)
    }

    pub(crate) fn id(&self) -> String {
        sha256_id(self.hash())
    }

    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.0
    }
}

/// The domain, a zero byte, then `parts` separated by zero bytes.
pub(crate) fn joined(domain: &str, parts: &[&[u8]]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(domain.as_bytes());
    hash.update([0]);
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            hash.update([0]);
        }
        hash.update(part);
    }
    hash.finalize().into()
}

pub(crate) struct BigEndian(Sha256);

impl BigEndian {
    pub(crate) fn new(domain: &str) -> Self {
        let mut hash = Sha256::new();
        hash.update(domain.as_bytes());
        hash.update([0]);
        Self(hash)
    }

    pub(crate) fn field(&mut self, value: &str) -> &mut Self {
        self.u32(value.len() as u32);
        self.0.update(value.as_bytes());
        self
    }

    pub(crate) fn list<S: AsRef<str>>(&mut self, values: &[S]) -> &mut Self {
        self.u32(values.len() as u32);
        for value in values {
            self.field(value.as_ref());
        }
        self
    }

    pub(crate) fn u32(&mut self, value: u32) -> &mut Self {
        self.0.update(value.to_be_bytes());
        self
    }

    pub(crate) fn finish(self) -> [u8; 32] {
        self.0.finalize().into()
    }
}

/// The CID atproto gives a blob of these bytes: CIDv1, raw codec, SHA-256,
/// base32 with the `b` multibase prefix (`bafkrei...`).
pub fn blob_cid(bytes: &[u8]) -> String {
    let mut cid = vec![0x01, 0x55, 0x12, 0x20];
    cid.extend_from_slice(&sha256(bytes));
    format!("b{}", base32(&cid))
}

/// Whether `cid` has the shape [`blob_cid`] produces (any digest).
pub(crate) fn is_raw_sha256_cid(cid: &str) -> bool {
    cid.len() == 59 && cid.starts_with("bafkrei") && cid[1..].bytes().all(|b| BASE32.contains(&b))
}

const BASE32: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// RFC 4648 base32, lowercase, no padding.
fn base32(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len() * 8 / 5 + 1);
    let (mut buffer, mut bits) = (0u32, 0u32);
    for &byte in data {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(BASE32[((buffer >> bits) & 31) as usize] as char);
        }
        buffer &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(BASE32[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leb128() {
        let mut c = Canonical::new("d");
        c.uint(0).uint(127).uint(128).uint(300);
        assert_eq!(c.into_bytes(), [b'd', 0, 0, 0x7f, 0x80, 0x01, 0xac, 0x02]);
    }

    #[test]
    fn empty_blob_cid() {
        // The well-known CID of an empty raw block.
        assert_eq!(
            blob_cid(b""),
            "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku"
        );
        assert!(is_raw_sha256_cid(&blob_cid(b"x")));
    }
}
