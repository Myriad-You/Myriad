-- Generation jobs for character rigs: one row per job, whoever asked for it,
-- and one row per step the job ran. The rows are the job's state; the
-- process running a job writes its progress here and renews its lease
-- (`heartbeat_at`), and a running job whose lease has lapsed is one whose
-- process went away.
-- Created by 004 and by schema_check::ensure_rig_jobs_tables; safe to run
-- again.
CREATE TABLE IF NOT EXISTS rig_jobs (
    id VARCHAR(32) PRIMARY KEY,
    -- What the job makes: `bust`, `plain`, `figure`, `refit`, `load`.
    kind VARCHAR(32) NOT NULL,
    -- Who asked, as `user:<id>`; the key of everything below that is per caller.
    caller VARCHAR(96) NOT NULL,
    -- The site account the job belongs to, when the caller is one.
    owner_user_id INTEGER REFERENCES users(id) ON DELETE CASCADE,
    -- Whose the job is, and so where what it makes is kept: `site` for the
    -- site's own (`services::rig_jobs::Owner`).
    owner_scope VARCHAR(96) NOT NULL DEFAULT 'site',
    -- What a running job of the same input is joined by instead of started again.
    subject VARCHAR(512),
    -- What the job was asked to work from and how, in the caller's terms:
    -- references, never the bytes. `rig_job_keys.request_digest` is of it.
    input JSONB NOT NULL,
    -- What the job's steps run from, in the pipeline's own terms: its picture
    -- (a reference, never the bytes) and what is made of it. A row without
    -- one is not run from its record.
    pipeline_input JSONB,
    state VARCHAR(16) NOT NULL DEFAULT 'queued'
        CHECK (state IN ('queued', 'running', 'succeeded', 'failed', 'cancelled')),
    -- Where the work stands, as the pipeline reports it.
    progress JSONB NOT NULL DEFAULT '{}'::jsonb,
    -- Times a process began running the job: the attempt a run is, by which
    -- a run whose job was run again is fenced out.
    attempts INTEGER NOT NULL DEFAULT 0,
    error_code VARCHAR(64),
    error_message TEXT,
    -- The failure as the API answered it.
    error_detail JSONB,
    -- Where the result is kept, e.g. `turn-archive:<id>`.
    result_ref VARCHAR(255),
    -- `ai_cost_ledger.task_id` of every paid call the job made.
    ledger_task_id VARCHAR(160) NOT NULL,
    -- The process running the job and when it last said it still is.
    runner VARCHAR(64),
    heartbeat_at TIMESTAMPTZ,
    cancel_requested_at TIMESTAMPTZ,
    -- When a tenant's job was given back to its period's count
    -- (`rig_api_job_usage`): it failed for the platform's own reasons, or
    -- nothing of it ever ran (it waited for a place and never started);
    -- given back once.
    refunded_at TIMESTAMPTZ,
    -- Which parts of its end the caller has had: `psd`, `keys`, `failure`.
    delivered JSONB NOT NULL DEFAULT '{}'::jsonb,
    -- What a run of the job needs besides its input, so that a job whose
    -- process went away is run again from its record; NULL for one that is not.
    run_spec JSONB,
    -- While no run of the job has begun (it waits for a place, `attempts` 0),
    -- the latest it may start; from its first run, when it is past its time,
    -- over all its runs.
    deadline_at TIMESTAMPTZ,
    -- The process whose run wrote the job's end (with `attempts`, that run);
    -- NULL for an end a sweep or a cancel of a job put back wrote.
    ended_by VARCHAR(64),
    -- A job put back to be run again is not taken up before this (its back-off).
    not_before TIMESTAMPTZ,
    -- Times it was put back because its run's lease lapsed.
    lapse_resumes INTEGER NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    started_at TIMESTAMPTZ,
    ended_at TIMESTAMPTZ,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

ALTER TABLE rig_jobs ADD COLUMN IF NOT EXISTS owner_scope VARCHAR(96) NOT NULL DEFAULT 'site';
ALTER TABLE rig_jobs ADD COLUMN IF NOT EXISTS pipeline_input JSONB;
ALTER TABLE rig_jobs ADD COLUMN IF NOT EXISTS refunded_at TIMESTAMPTZ;
ALTER TABLE rig_jobs ADD COLUMN IF NOT EXISTS run_spec JSONB;
ALTER TABLE rig_jobs ADD COLUMN IF NOT EXISTS deadline_at TIMESTAMPTZ;
ALTER TABLE rig_jobs ADD COLUMN IF NOT EXISTS ended_by VARCHAR(64);
ALTER TABLE rig_jobs ADD COLUMN IF NOT EXISTS not_before TIMESTAMPTZ;
ALTER TABLE rig_jobs ADD COLUMN IF NOT EXISTS lapse_resumes INTEGER NOT NULL DEFAULT 0;

CREATE INDEX IF NOT EXISTS idx_rig_jobs_caller_created
    ON rig_jobs (caller, created_at);
CREATE INDEX IF NOT EXISTS idx_rig_jobs_owner
    ON rig_jobs (owner_user_id);
CREATE INDEX IF NOT EXISTS idx_rig_jobs_ended
    ON rig_jobs (ended_at);
-- The jobs holding a place, by when their lease was last renewed.
CREATE INDEX IF NOT EXISTS idx_rig_jobs_active_heartbeat
    ON rig_jobs (heartbeat_at) WHERE state IN ('queued', 'running');

-- A caller's key for one submission and the job it gave. The same key with
-- the same request gives the same job; with another request it is refused.
-- A key whose job failed or was cancelled is let go by the next submission
-- under it; keys expire after a day (`services::rig_jobs::KEY_TTL`).
CREATE TABLE IF NOT EXISTS rig_job_keys (
    caller VARCHAR(96) NOT NULL,
    idempotency_key VARCHAR(255) NOT NULL,
    job_id VARCHAR(32) NOT NULL REFERENCES rig_jobs(id) ON DELETE CASCADE,
    -- SHA-256 of what was asked under the key.
    request_digest VARCHAR(64) NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (caller, idempotency_key)
);
CREATE INDEX IF NOT EXISTS idx_rig_job_keys_job ON rig_job_keys (job_id);
CREATE INDEX IF NOT EXISTS idx_rig_job_keys_created ON rig_job_keys (created_at);

CREATE TABLE IF NOT EXISTS rig_job_steps (
    job_id VARCHAR(32) NOT NULL REFERENCES rig_jobs(id) ON DELETE CASCADE,
    -- Order the step began in, within its job.
    seq INTEGER NOT NULL,
    name VARCHAR(64) NOT NULL,
    state VARCHAR(16) NOT NULL
        CHECK (state IN ('running', 'succeeded', 'failed', 'cancelled')),
    -- Calls made for the step: the first and each one tried again.
    attempts INTEGER NOT NULL DEFAULT 1,
    -- Where the step's work ran: `hf_space`, `image_provider`, or
    -- `hf_space+image_provider` for a step that asks the Space and may draw again;
    -- `none` for one that asked no backend (what it needed was in the cache).
    backend VARCHAR(32) NOT NULL,
    -- Which one: the Space's name, the image provider and model.
    backend_target VARCHAR(255),
    started_at TIMESTAMPTZ NOT NULL,
    ended_at TIMESTAMPTZ,
    wall_seconds DOUBLE PRECISION,
    -- As the backend reported it; NULL when it reports none.
    gpu_seconds DOUBLE PRECISION,
    PRIMARY KEY (job_id, seq)
);

-- Every paid call a job sends, recorded and committed before it is sent:
-- what it is for, and whether it was answered. A call still `sent` when its
-- job's process went away is `unsettled` (`services::rig_jobs::interrupt`),
-- and an estimate of it is written to the ledger under its id, which a late
-- answer then replaces (`ai_cost_ledger.call_id`).
CREATE TABLE IF NOT EXISTS rig_job_calls (
    id VARCHAR(40) PRIMARY KEY,
    job_id VARCHAR(32) NOT NULL REFERENCES rig_jobs(id) ON DELETE CASCADE,
    -- The job's attempt (`rig_jobs.attempts`) that sent it.
    attempt INTEGER NOT NULL,
    -- The step it was sent for (`rig_job_steps.name`), and what it makes
    -- (`turn-0` …, `redraw-1` …).
    step VARCHAR(64) NOT NULL,
    artefact VARCHAR(64) NOT NULL,
    -- Where it went: `<provider>/<model>`.
    target VARCHAR(255) NOT NULL,
    -- What the ledger is told of it should no answer come (the provider's
    -- usage is only known from its answer).
    estimated_input_tokens INTEGER NOT NULL DEFAULT 0,
    estimated_output_tokens INTEGER NOT NULL DEFAULT 0,
    state VARCHAR(16) NOT NULL DEFAULT 'sent'
        CHECK (state IN ('sent', 'answered', 'failed', 'unsettled')),
    sent_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    settled_at TIMESTAMPTZ
);
-- The process that sent it: its calls still out when it stops are unsettled
-- then (`services::rig_jobs::release_at_exit`), whether or not their job ended.
ALTER TABLE rig_job_calls ADD COLUMN IF NOT EXISTS runner VARCHAR(64);
CREATE INDEX IF NOT EXISTS idx_rig_job_calls_job ON rig_job_calls (job_id, sent_at);
-- The calls not yet answered, for a job interrupted.
CREATE INDEX IF NOT EXISTS idx_rig_job_calls_sent
    ON rig_job_calls (job_id) WHERE state = 'sent';

-- The paid call a ledger row is of (`rig_job_calls.id`), for a job's: one row
-- a call, its estimate replaced by its answer.
ALTER TABLE ai_cost_ledger ADD COLUMN IF NOT EXISTS call_id VARCHAR(40);
CREATE UNIQUE INDEX IF NOT EXISTS idx_ai_cost_call
    ON ai_cost_ledger (call_id) WHERE call_id IS NOT NULL;
