-- How names are read aloud, as she learned it from talk or looked it up: one
-- row a name as written and the language of her voice it is for. Read in
-- place of the name only where her words go to a voice (`merope::readings`);
-- what is shown stays as written. One list for the site, kept under the site
-- owner (`user_id`). `learned_from` is who told her (none once their account
-- is gone, or when she looked it up); `learned_in` is where: `own_private`
-- (the site owner's private talk), `others_private`, `group`, `web`.
-- `source` is `told`, `corrected` or `looked_up`. Not part of her move,
-- backup or export yet.
-- Created by migration 004 and, for databases already past it, by the
-- startup heal `ensure_name_readings_table`; both run this same file.
CREATE TABLE IF NOT EXISTS agent_name_readings (
    id SERIAL PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    written TEXT NOT NULL,
    lang VARCHAR(8) NOT NULL,
    reading TEXT NOT NULL,
    common_word BOOLEAN NOT NULL DEFAULT FALSE,
    source VARCHAR(16) NOT NULL,
    learned_from INTEGER REFERENCES users(id) ON DELETE SET NULL,
    learned_in VARCHAR(16) NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_agent_name_readings_written
    ON agent_name_readings (user_id, written, lang);
