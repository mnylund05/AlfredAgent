-- Test runner: stores results of cargo test runs triggered via the API.
CREATE TABLE IF NOT EXISTS test_runs (
    id TEXT PRIMARY KEY,
    suite_id TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'running',
    tests_passed INTEGER DEFAULT 0,
    tests_failed INTEGER DEFAULT 0,
    tests_total INTEGER DEFAULT 0,
    duration_secs REAL,
    output TEXT DEFAULT '',
    started_at TEXT NOT NULL,
    finished_at TEXT
);
