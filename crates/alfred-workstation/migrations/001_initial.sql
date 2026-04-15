-- Alfred Workstation: combined deploy-manager + wake-word schema
-- All tables in a single SQLite database

-- ============================================================
-- Deploy Manager Tables
-- ============================================================

CREATE TABLE IF NOT EXISTS nodes (
    hostname        TEXT PRIMARY KEY,
    ip_address      TEXT NOT NULL UNIQUE,
    mac_address     TEXT,
    role            TEXT NOT NULL CHECK (role IN ('MANAGER', 'WORKER', 'SATELLITE')),
    hardware_type   TEXT NOT NULL CHECK (hardware_type IN ('PI5_8GB', 'PI5_4GB', 'PI_ZERO_2W', 'JETSON_ORIN_NANO')),
    swarm_status    TEXT,
    swarm_node_id   TEXT,
    is_reachable    INTEGER NOT NULL DEFAULT 0,
    ssh_verified    INTEGER NOT NULL DEFAULT 0,
    last_seen       TEXT,
    last_error      TEXT,
    has_hailo       INTEGER NOT NULL DEFAULT 0,
    has_audio_hat   INTEGER NOT NULL DEFAULT 0,
    has_nvme        INTEGER NOT NULL DEFAULT 0,
    metrics         TEXT,  -- JSON
    ssh_user        TEXT NOT NULL DEFAULT 'alfred',
    ssh_port        INTEGER NOT NULL DEFAULT 22,
    created_at      TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at      TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS deployments (
    id              TEXT PRIMARY KEY,
    type            TEXT NOT NULL CHECK (type IN ('FULL', 'PHASE', 'STACK', 'ROLLBACK')),
    status          TEXT NOT NULL DEFAULT 'PENDING'
                    CHECK (status IN ('PENDING', 'RUNNING', 'COMPLETED', 'FAILED', 'CANCELLED', 'PAUSED')),
    name            TEXT,
    description     TEXT,
    created_at      TEXT NOT NULL DEFAULT (datetime('now')),
    started_at      TEXT,
    completed_at    TEXT,
    initiated_by    TEXT NOT NULL DEFAULT 'system',
    configuration   TEXT,  -- JSON: {phases, node_overrides}
    result          TEXT,  -- JSON
    error_message   TEXT,
    error_details   TEXT,  -- JSON
    total_steps     INTEGER NOT NULL DEFAULT 0,
    completed_steps INTEGER NOT NULL DEFAULT 0,
    current_step    TEXT
);

CREATE TABLE IF NOT EXISTS phase_executions (
    id              TEXT PRIMARY KEY,
    deployment_id   TEXT NOT NULL REFERENCES deployments(id) ON DELETE CASCADE,
    phase_number    INTEGER NOT NULL,
    phase_name      TEXT NOT NULL,
    node_hostname   TEXT NOT NULL REFERENCES nodes(hostname),
    status          TEXT NOT NULL DEFAULT 'PENDING'
                    CHECK (status IN ('PENDING', 'WAITING', 'RUNNING', 'COMPLETED', 'FAILED', 'SKIPPED', 'CANCELLED')),
    created_at      TEXT NOT NULL DEFAULT (datetime('now')),
    started_at      TEXT,
    completed_at    TEXT,
    output_log      TEXT,
    error_log       TEXT,
    exit_code       INTEGER,
    progress_percent INTEGER NOT NULL DEFAULT 0,
    current_step    TEXT
);

CREATE INDEX IF NOT EXISTS idx_phase_exec_deployment ON phase_executions(deployment_id);
CREATE INDEX IF NOT EXISTS idx_phase_exec_node ON phase_executions(node_hostname);

CREATE TABLE IF NOT EXISTS backups (
    id              TEXT PRIMARY KEY,
    name            TEXT NOT NULL,
    description     TEXT,
    backup_type     TEXT NOT NULL CHECK (backup_type IN ('full', 'config', 'database', 'volumes')),
    status          TEXT NOT NULL DEFAULT 'pending'
                    CHECK (status IN ('pending', 'in_progress', 'completed', 'failed')),
    file_path       TEXT,
    file_size_bytes INTEGER,
    includes_configs  INTEGER NOT NULL DEFAULT 0,
    includes_database INTEGER NOT NULL DEFAULT 0,
    includes_volumes  INTEGER NOT NULL DEFAULT 0,
    includes_secrets  INTEGER NOT NULL DEFAULT 0,
    backup_metadata TEXT,  -- JSON
    source_nodes    TEXT,  -- JSON array
    source_stacks   TEXT,  -- JSON array
    started_at      TEXT,
    completed_at    TEXT,
    error_message   TEXT,
    restored_at     TEXT,
    restored_by     TEXT,
    created_at      TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS backup_schedules (
    id              TEXT PRIMARY KEY,
    name            TEXT NOT NULL,
    schedule_type   TEXT NOT NULL CHECK (schedule_type IN ('daily', 'weekly', 'monthly')),
    cron_expression TEXT,
    backup_type     TEXT NOT NULL,
    include_configs  INTEGER NOT NULL DEFAULT 0,
    include_database INTEGER NOT NULL DEFAULT 0,
    include_volumes  INTEGER NOT NULL DEFAULT 0,
    retention_count INTEGER NOT NULL DEFAULT 7,
    is_enabled      INTEGER NOT NULL DEFAULT 1,
    last_run_at     TEXT,
    next_run_at     TEXT,
    created_at      TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at      TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS audit_logs (
    id              TEXT PRIMARY KEY,
    timestamp       TEXT NOT NULL DEFAULT (datetime('now')),
    user            TEXT NOT NULL DEFAULT 'system',
    action          TEXT NOT NULL,
    resource_type   TEXT,
    resource_id     TEXT,
    details         TEXT,  -- JSON
    message         TEXT,
    ip_address      TEXT,
    level           TEXT NOT NULL DEFAULT 'info'
);

CREATE INDEX IF NOT EXISTS idx_audit_timestamp ON audit_logs(timestamp);

-- ============================================================
-- Wake Word Tables
-- ============================================================

CREATE TABLE IF NOT EXISTS wake_words (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    name            TEXT NOT NULL,
    description     TEXT,
    created_at      TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at      TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS samples (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    wake_word_id    INTEGER NOT NULL REFERENCES wake_words(id) ON DELETE CASCADE,
    filename        TEXT NOT NULL,
    sample_type     TEXT NOT NULL DEFAULT 'positive' CHECK (sample_type IN ('positive', 'negative')),
    duration_ms     INTEGER NOT NULL,
    sample_rate     INTEGER NOT NULL DEFAULT 16000,
    is_valid        INTEGER NOT NULL DEFAULT 1,
    quality_notes   TEXT,
    created_at      TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE INDEX IF NOT EXISTS idx_samples_wake_word ON samples(wake_word_id);
CREATE INDEX IF NOT EXISTS idx_samples_type ON samples(wake_word_id, sample_type);

CREATE TABLE IF NOT EXISTS trained_models (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    wake_word_id    INTEGER NOT NULL REFERENCES wake_words(id) ON DELETE CASCADE,
    version         INTEGER NOT NULL DEFAULT 1,
    model_path      TEXT NOT NULL,
    model_size      TEXT NOT NULL DEFAULT 'small' CHECK (model_size IN ('tiny', 'small', 'medium')),
    epochs          INTEGER NOT NULL DEFAULT 50,
    accuracy        REAL NOT NULL DEFAULT 0.0,
    false_accept_rate REAL NOT NULL DEFAULT 0.0,
    false_reject_rate REAL NOT NULL DEFAULT 0.0,
    val_loss        REAL NOT NULL DEFAULT 0.0,
    train_positive  INTEGER NOT NULL DEFAULT 0,
    train_negative  INTEGER NOT NULL DEFAULT 0,
    file_size_bytes INTEGER NOT NULL DEFAULT 0,
    created_at      TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE INDEX IF NOT EXISTS idx_models_wake_word ON trained_models(wake_word_id);

CREATE TABLE IF NOT EXISTS ww_deployments (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    model_id        INTEGER REFERENCES trained_models(id) ON DELETE SET NULL,
    node_name       TEXT NOT NULL,
    node_ip         TEXT NOT NULL,
    status          TEXT NOT NULL DEFAULT 'pending'
                    CHECK (status IN ('pending', 'deploying', 'deployed', 'failed', 'rolled_back')),
    remote_model_path TEXT,
    previous_model_path TEXT,
    error_message   TEXT,
    deployed_at     TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE INDEX IF NOT EXISTS idx_ww_deploy_model ON ww_deployments(model_id);
