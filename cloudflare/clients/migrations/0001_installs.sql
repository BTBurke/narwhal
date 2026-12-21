-- One row per install (docs/signing-in.md, "The install service"). No DIDs,
-- no tokens. A removed install keeps its row with the key cleared, so its
-- hostname is never given out again.
CREATE TABLE installs (
    hostname   TEXT PRIMARY KEY,
    kid        TEXT,              -- the key's did:key; NULL once removed
    jwk        TEXT,              -- the public JWK {kty, crv, x, y}; NULL once removed
    machine    TEXT NOT NULL,     -- the display name (label.js displayName), may be empty
    os         TEXT NOT NULL,     -- linux, macos or windows
    created_at INTEGER NOT NULL,  -- unix seconds
    removed_at INTEGER
);

CREATE UNIQUE INDEX installs_kid ON installs (kid) WHERE kid IS NOT NULL;
