// src/db.rs
use anyhow::Result;
use rusqlite::Connection;

pub fn open(path: &str) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.execute_batch(SCHEMA)?;
    conn.execute_batch(BENCH_SCHEMA)?;
    Ok(conn)
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS files (
    path       TEXT PRIMARY KEY,
    mtime_unix INTEGER NOT NULL,
    parsed_at  TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS messages (
    uuid        TEXT PRIMARY KEY,
    session_id  TEXT NOT NULL,
    project     TEXT NOT NULL,
    ts          TEXT NOT NULL,
    day         TEXT NOT NULL,
    model       TEXT,
    input_tokens          INTEGER NOT NULL DEFAULT 0,
    output_tokens         INTEGER NOT NULL DEFAULT 0,
    cache_read_tokens     INTEGER NOT NULL DEFAULT 0,
    cache_creation_tokens INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_messages_day     ON messages(day);
CREATE INDEX IF NOT EXISTS idx_messages_session ON messages(session_id);

CREATE TABLE IF NOT EXISTS tool_calls (
    id           INTEGER PRIMARY KEY,
    message_uuid TEXT NOT NULL REFERENCES messages(uuid),
    session_id   TEXT NOT NULL,
    day          TEXT NOT NULL,
    tool_name    TEXT NOT NULL,
    is_mcp       INTEGER NOT NULL,
    mcp_server   TEXT,
    UNIQUE(message_uuid, tool_name, id)
);
CREATE INDEX IF NOT EXISTS idx_tools_day ON tool_calls(day);
"#;

// --- v0.2 bench mode ---------------------------------------------------
// Tabel "nempel di DB yang sama" (§9). Satu job = satu (task × arm × rep).
// Treatment variable: arm. 'mcp' = MCP tools boleh dipanggil; 'nomcp' =
// diblokir via --disallowed-tools mcp__* (context sistem identik — beda
// cuma boleh-tidaknya tool dipanggil). Inilah yang bunuh selection effect:
// prompt, repo, model, mcp-config sama persis, variabel tunggal = MCP.
const BENCH_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS bench_jobs (
    id                     INTEGER PRIMARY KEY,
    task_id                TEXT NOT NULL,
    arm                    TEXT NOT NULL,        -- 'mcp' | 'nomcp'
    rep                    INTEGER NOT NULL,     -- index repetisi (1..)
    model                  TEXT,
    prompt                 TEXT NOT NULL,        -- snapshot (immutable record)
    cwd                    TEXT NOT NULL,
    block_pattern          TEXT,                 -- disallow glob; NULL utk arm='mcp'
    status                 TEXT NOT NULL,        -- done|failed|timeout
    started_at             TEXT,
    finished_at            TEXT,
    duration_ms            INTEGER,
    num_turns              INTEGER,
    input_tokens           INTEGER DEFAULT 0,
    output_tokens          INTEGER DEFAULT 0,
    cache_read_tokens      INTEGER DEFAULT 0,
    cache_creation_tokens  INTEGER DEFAULT 0,
    cost_usd               REAL DEFAULT 0,
    n_tool_calls           INTEGER DEFAULT 0,
    n_mcp_calls            INTEGER DEFAULT 0,
    session_id             TEXT,
    exit_code              INTEGER,
    error                  TEXT,
    result_text            TEXT,
    UNIQUE(task_id, arm, rep)
);
CREATE INDEX IF NOT EXISTS idx_bench_jobs_task ON bench_jobs(task_id, arm);

-- Verdict keberhasilan task per job. Success-token bukan ukuran kualitas —
-- kalau arm 'mcp' lebih irit TAPI gagal ngerjain task, simpulannya beda.
-- Default manual; auto-judge v0.2.x.
CREATE TABLE IF NOT EXISTS bench_judgments (
    job_id     INTEGER PRIMARY KEY REFERENCES bench_jobs(id) ON DELETE CASCADE,
    verdict    TEXT NOT NULL,               -- success|partial|fail
    judge      TEXT NOT NULL,               -- manual|auto
    notes      TEXT,
    judged_at  TEXT NOT NULL
);
"#;
