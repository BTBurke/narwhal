//! A client of atproto spaces (proposal 0016), for the app and the server.
//!
//! Turns a delegation token into a space credential bound to a key we hold,
//! and makes signed reads with it. No gpui and no mail format here: callers
//! hand the bytes and ops to the `comail` crate. See `docs/signing-in.md`
//! "Reading a space".
