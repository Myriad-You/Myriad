-- The Figure Studio apps connected to this site, one row each: a key that
-- reads and edits the site owner's figures and opens nothing else. The key is
-- kept only as its sha256; `token_hint` is the `mfs_` prefix and 8
-- characters. Removing one deletes its row.
-- Created by migration 004 and, for databases already past it, by the
-- startup heal `ensure_figure_studio_keys_table`; both run this same file.
CREATE TABLE IF NOT EXISTS figure_studio_keys (
    -- `fsk_<uuid simple>`.
    id VARCHAR(40) PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name VARCHAR(80) NOT NULL,
    token_hash VARCHAR(64) NOT NULL,
    token_hint VARCHAR(12) NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    last_used_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_figure_studio_keys_token
    ON figure_studio_keys (token_hash);
CREATE INDEX IF NOT EXISTS idx_figure_studio_keys_user
    ON figure_studio_keys (user_id, created_at);
