CREATE INDEX IF NOT EXISTS idx_deployments_status_created
    ON deployments (status, created_at);
