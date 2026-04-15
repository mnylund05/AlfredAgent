-- Persist Docker Swarm join tokens so they survive process restarts.
CREATE TABLE IF NOT EXISTS swarm_tokens (
    deployment_id TEXT PRIMARY KEY,
    token TEXT NOT NULL,
    captured_at TEXT NOT NULL DEFAULT (datetime('now'))
);
