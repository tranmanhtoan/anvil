//! Phase 2b schema migrations (entries 14-16). Append only, never edit a shipped entry.
pub(crate) const P2B: [&str; 3] = [
    // 14: gate verdict on a turn's statistics row, and the cascade tables
    "ALTER TABLE engine_task_stats ADD COLUMN gate TEXT CHECK (gate IN ('passed','failed'));
CREATE TABLE cascade_runs (
  id TEXT PRIMARY KEY, session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  project_id TEXT NOT NULL, engine_id TEXT NOT NULL, task_type TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('running','awaiting_escalation','finished')),
  verdict TEXT, reason TEXT, threshold INTEGER NOT NULL, gate_failures INTEGER NOT NULL DEFAULT 0,
  base_sha TEXT NOT NULL, oracle_engine TEXT, child_session_id TEXT,
  packet_json TEXT, packet_sha256 TEXT, packet_bytes INTEGER,
  started_at INTEGER NOT NULL, finished_at INTEGER);
CREATE UNIQUE INDEX idx_cascade_one_running ON cascade_runs(session_id) WHERE state = 'running';
CREATE INDEX idx_cascade_session ON cascade_runs(session_id, started_at);
CREATE TABLE cascade_gate_runs (
  id INTEGER PRIMARY KEY AUTOINCREMENT, run_id TEXT NOT NULL REFERENCES cascade_runs(id) ON DELETE CASCADE,
  seq INTEGER NOT NULL, session_id TEXT NOT NULL, result TEXT NOT NULL CHECK (result IN ('passed','failed','error')),
  failed_step TEXT, exit_code INTEGER, timed_out INTEGER NOT NULL DEFAULT 0, duration_ms INTEGER NOT NULL,
  steps_json TEXT NOT NULL, trace_json TEXT, stats_row_id INTEGER,
  gate_inputs_changed INTEGER NOT NULL DEFAULT 0,
  started_at INTEGER NOT NULL);",
    // 15: egress audit (plain TEXT ids, no foreign keys: the audit outlives runs and sessions)
    "CREATE TABLE cascade_oracle_calls (
  id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL CHECK (kind IN ('escalation','advice')),
  run_id TEXT, session_id TEXT NOT NULL,
  child_session_id TEXT, withheld_files TEXT NOT NULL DEFAULT '[]', oracle_engine TEXT NOT NULL, vendor TEXT NOT NULL,
  locality TEXT NOT NULL CHECK (locality IN ('local','cloud')),
  consent TEXT NOT NULL CHECK (consent IN ('auto','manual_confirmed','tool_allow_cloud','local')),
  packet_sha256 TEXT NOT NULL, packet_bytes INTEGER NOT NULL, created_at INTEGER NOT NULL);",
    // 16: adopted project gates (outside the repository) with the baseline run result
    "CREATE TABLE project_gates (
  project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
  config_json TEXT NOT NULL, source TEXT NOT NULL CHECK (source IN ('file','detected','inline')),
  file_sha256 TEXT, adopted_at INTEGER NOT NULL,
  baseline TEXT CHECK (baseline IN ('passed','failed','error')), baseline_failed_step TEXT);",
];
