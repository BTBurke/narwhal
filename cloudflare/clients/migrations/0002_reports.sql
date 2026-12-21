-- Reports (docs/reports.md): the index. Each report's JSON is in R2 under
-- `<report_id>.json`; this table is what `just reports` lists, and what the
-- daily cap and the once-only rule are checked against. `did` and `handle`
-- are what the app claimed, not proven.
CREATE TABLE reports (
    report_id   TEXT PRIMARY KEY,  -- the app's UUID
    hostname    TEXT NOT NULL,     -- the install that sent it
    type        TEXT NOT NULL,     -- error or feedback
    did         TEXT,              -- claimed; NULL when signed out
    handle      TEXT,              -- claimed
    version     TEXT,
    os          TEXT,
    bytes       INTEGER NOT NULL,
    received_at INTEGER NOT NULL,  -- unix seconds
    notified    TEXT               -- sent, skipped or failed: the DM to the developers
);

CREATE INDEX reports_hostname ON reports (hostname, received_at);
CREATE INDEX reports_received ON reports (received_at);
