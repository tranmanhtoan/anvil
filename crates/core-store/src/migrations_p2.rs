//! Phase 2 schema migrations (entries 2-13). Append only, never edit a shipped entry.

pub(crate) const P2: [&str; 12] = [
    // 2: team roster
    "CREATE TABLE team_roster (engine_id TEXT PRIMARY KEY,
  role TEXT NOT NULL CHECK (role IN ('lead','deputy','multimodal','member')),
  enabled INTEGER NOT NULL DEFAULT 1, priority INTEGER NOT NULL DEFAULT 100,
  created_at INTEGER NOT NULL);
CREATE UNIQUE INDEX idx_roster_one_lead ON team_roster(role) WHERE role = 'lead';",
    // 3: engine health (probation is derived at read time, never stored)
    "CREATE TABLE engine_health (engine_id TEXT PRIMARY KEY,
  status TEXT NOT NULL DEFAULT 'healthy' CHECK (status IN ('healthy','degraded','down')),
  consecutive_failures INTEGER NOT NULL DEFAULT 0, cooldown_until INTEGER,
  down_count INTEGER NOT NULL DEFAULT 0, last_error_class TEXT, updated_at INTEGER NOT NULL);",
    // 4: per-engine task statistics
    "CREATE TABLE engine_task_stats (id INTEGER PRIMARY KEY AUTOINCREMENT, engine_id TEXT NOT NULL,
  session_id TEXT, task_type TEXT NOT NULL, outcome TEXT NOT NULL CHECK (outcome IN ('done','failed')),
  latency_ms INTEGER NOT NULL, cost_usd REAL NOT NULL DEFAULT 0, finished_at INTEGER NOT NULL);
CREATE INDEX idx_stats_engine_time ON engine_task_stats(engine_id, finished_at);
CREATE INDEX idx_stats_engine_type ON engine_task_stats(engine_id, task_type, finished_at);",
    // 5: failovers
    "CREATE TABLE failovers (id INTEGER PRIMARY KEY AUTOINCREMENT,
  from_session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  to_session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  from_engine TEXT NOT NULL, to_engine TEXT NOT NULL, reason TEXT NOT NULL, created_at INTEGER NOT NULL);",
    // 6: knowledge runs
    "CREATE TABLE knowledge_runs (id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  state TEXT NOT NULL CHECK (state IN ('running','done','failed')), error TEXT,
  started_at INTEGER NOT NULL, finished_at INTEGER, head_commit TEXT, git_available INTEGER NOT NULL DEFAULT 0,
  include_ai INTEGER NOT NULL DEFAULT 0, files_scanned INTEGER NOT NULL DEFAULT 0, files_skipped INTEGER NOT NULL DEFAULT 0,
  chunks_total INTEGER NOT NULL DEFAULT 0, kept INTEGER NOT NULL DEFAULT 0,
  duplicates_removed INTEGER NOT NULL DEFAULT 0, too_short_removed INTEGER NOT NULL DEFAULT 0,
  data_file_removed INTEGER NOT NULL DEFAULT 0, secret_removed INTEGER NOT NULL DEFAULT 0,
  ai_authored_excluded INTEGER NOT NULL DEFAULT 0,
  ai_authored_total INTEGER NOT NULL DEFAULT 0, human_total INTEGER NOT NULL DEFAULT 0,
  basis_json TEXT NOT NULL DEFAULT '{}', params_json TEXT NOT NULL DEFAULT '{}');
CREATE INDEX idx_kruns_project ON knowledge_runs(project_id, started_at);",
    // 7: knowledge chunks plus external-content FTS5 (text is stored once, in knowledge_chunks)
    "CREATE TABLE knowledge_chunks (id INTEGER PRIMARY KEY AUTOINCREMENT,
  run_id TEXT NOT NULL REFERENCES knowledge_runs(id) ON DELETE CASCADE,
  path TEXT NOT NULL, start_line INTEGER NOT NULL, end_line INTEGER NOT NULL, content_hash TEXT NOT NULL,
  provenance TEXT NOT NULL CHECK (provenance IN ('human','ai')),
  basis TEXT NOT NULL CHECK (basis IN ('ledger','git','mixed','none')),
  outcome TEXT NOT NULL CHECK (outcome IN ('kept','duplicate','too_short','data_file','secret_removed','ai_excluded')),
  text TEXT);
CREATE INDEX idx_kchunks_run ON knowledge_chunks(run_id, outcome);
CREATE VIRTUAL TABLE knowledge_fts USING fts5(text, content='knowledge_chunks', content_rowid='id');
CREATE TRIGGER knowledge_chunks_ad AFTER DELETE ON knowledge_chunks WHEN old.outcome = 'kept'
BEGIN INSERT INTO knowledge_fts(knowledge_fts, rowid, text) VALUES ('delete', old.id, old.text); END;",
    // 8: AI line ledger (line_hash = xxh3_64(trimmed line) cast `as i64`; SQLite INTEGER is signed)
    "CREATE TABLE ai_line_ledger (project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  path TEXT NOT NULL, line_hash INTEGER NOT NULL, session_id TEXT, engine_id TEXT, applied_at INTEGER NOT NULL,
  PRIMARY KEY (project_id, path, line_hash));",
    // 9: API tokens
    "CREATE TABLE api_tokens (id TEXT PRIMARY KEY, label TEXT NOT NULL, token_sha256 TEXT NOT NULL UNIQUE,
  scope TEXT NOT NULL CHECK (scope IN ('admin','viewer')), created_at INTEGER NOT NULL, last_used_at INTEGER, revoked_at INTEGER);",
    // 10: fleet instances
    "CREATE TABLE fleet_instances (id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, base_url TEXT NOT NULL,
  ca_pem TEXT, allow_plain_http INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL);",
    // 11: brain packs
    "CREATE TABLE brain_packs (name TEXT NOT NULL, version TEXT NOT NULL, signer_fingerprint TEXT NOT NULL,
  manifest_sha256 TEXT NOT NULL, install_path TEXT NOT NULL, installed_at INTEGER NOT NULL, PRIMARY KEY (name, version));",
    // 12: pack skills
    "CREATE TABLE pack_skills (pack_name TEXT NOT NULL, pack_version TEXT NOT NULL, skill TEXT NOT NULL,
  enabled INTEGER NOT NULL, PRIMARY KEY (pack_name, pack_version, skill),
  FOREIGN KEY (pack_name, pack_version) REFERENCES brain_packs(name, version) ON DELETE CASCADE);",
    // 13: trusted signing keys
    "CREATE TABLE trusted_keys (fingerprint TEXT PRIMARY KEY, public_key_b64 TEXT NOT NULL, label TEXT NOT NULL, added_at INTEGER NOT NULL);",
];
