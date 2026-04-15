# Alfred — Quick Start Operations Guide

A rapid-reference guide for day-to-day operations across all four Alfred applications.

## System Overview

Alfred is a distributed AI home assistant running on an 8-node edge computing cluster. Four Rust applications work together:

| Application | Binary | Port | Runs On | Purpose |
|-------------|--------|------|---------|---------|
| **CLI** | `alfred` | — | alfred-mgmt | Cluster management commands (SSH, Docker, certs) |
| **Workstation** | `alfred-workstation` | 8000 | alfred-mgmt | Deploy manager + wake word trainer (Web UI + API) |
| **Control** | `alfred-control` | 8200 | alfred-mgmt | Cluster control plane (API + Zenoh event bridge) |
| **Agent** | `alfred-agent` | 9100 | All nodes | Per-node agent with feature-flagged roles |

## Cluster Nodes

| Node | IP | Agent Role | Key Services |
|------|----|------------|--------------|
| alfred-mgmt | 192.168.8.30 | — | Docker Swarm manager, Zenoh router, Nginx |
| alfred-jetson | 192.168.8.20 | `jetson` | Ollama GPU inference |
| alfred-speech | 192.168.8.31 | `speech` | Whisper STT, Piper TTS |
| alfred-db | 192.168.8.32 | `db` | PostgreSQL, ChromaDB |
| alfred-gateway | 192.168.8.33 | — | SearXNG web search |
| alfred-ai-functions | 192.168.8.34 | `ai,satellite` | AI inference, memory, voice satellite |
| alfred-kitchen | 192.168.8.40 | `satellite` | Voice satellite (Pi Zero 2W) |
| alfred-bedroom | 192.168.8.41 | `satellite` | Voice satellite (Pi Zero 2W) |

## How They Interact

```
User Voice ──► Satellite (agent) ──► Zenoh ──► Speech (agent) ──► Zenoh ──► AI (agent)
                                                    │                           │
                                                    ▼                           ▼
                                              Whisper/Piper             Ollama + SearXNG
                                                    │                           │
                                                    ▼                           ▼
User Hears ◄── Satellite (agent) ◄── Zenoh ◄── TTS Audio          Memory (db agent)

Browser ──► Workstation (port 8000) ──► SSH to nodes (deploy/manage)
Browser ──► Control (port 8200) ──► Docker API + Zenoh events
CLI ──► SSH to nodes (phases, checks, backups, certs)
```

---

## CLI Quick Reference

### Health Checks

```bash
alfred check health          # Ping + SSH all nodes
alfred check validate        # System info (CPU, memory, disk)
alfred check deployment      # Agent + Docker status per node
```

### Deploy Code

```bash
alfred deploy all --dry-run  # Preview full deployment
alfred deploy all            # Deploy configs → control → agents → workstation
alfred deploy agent          # Deploy agents only (parallel)
alfred deploy configs        # Deploy config files only
```

### Distribute Binaries (without restart)

```bash
alfred distribute            # Copy binaries to all nodes
alfred distribute --nodes alfred-mgmt,alfred-speech
alfred distribute --dry-run
```

### Database Backup & Restore

```bash
alfred backup create         # Full PostgreSQL backup from alfred-db
alfred backup list           # List available backups
alfred backup test           # Verify backup integrity (no restore)
alfred backup restore        # Restore most recent (requires confirmation)
```

### Deployment Phases

```bash
alfred phase run 3           # Run single phase
alfred phase run-level 3     # Run all phases in level 3 (parallel)
alfred phase rollback 7      # Rollback phase (requires confirmation)
```

### Security

```bash
alfred security generate-ca         # Create CA certificate
alfred security generate-certs      # Generate per-node certs
alfred security distribute-certs    # Copy certs to nodes
alfred security create-secrets      # Create Docker secrets
alfred security rotate-secrets      # Rotate all secrets
```

### Satellite Audio

```bash
alfred audio detect-usb        # List USB audio devices
alfred audio test-quality      # Record 3-second sample
alfred audio set-volumes       # Set capture 80%, speaker 70%
alfred audio verify-satellite  # Full satellite health check
```

### Node Management

```bash
alfred node validate alfred-kitchen   # 6-point diagnostic
alfred node reboot alfred-kitchen     # Remote reboot
alfred node create-user alfred-kitchen  # Create alfred user
alfred node wipe alfred-kitchen       # Remove all data (confirmation required)
```

### Zenoh Mesh

```bash
alfred mesh status    # Show routers and peers
alfred mesh test      # 5-ping latency test
```

---

## Workstation Quick Reference (port 8000)

The workstation combines the deploy manager and wake word trainer, both served through a React frontend.

### Deploy Manager API

```bash
# Cluster operations
curl http://localhost:8000/api/cluster/status
curl http://localhost:8000/api/cluster/nodes
curl -X POST http://localhost:8000/api/cluster/health-check

# Start a full deployment
curl -X POST http://localhost:8000/api/deployments/ \
  -H "Content-Type: application/json" \
  -d '{"name": "v2.0 rollout", "phases": [10,11,12,13]}'

# Check deployment progress
curl http://localhost:8000/api/deployments/{id}/status

# Docker Swarm info
curl http://localhost:8000/api/swarm/services
curl http://localhost:8000/api/swarm/stacks

# AI assistant
curl -X POST http://localhost:8000/api/assistant/chat \
  -H "Content-Type: application/json" \
  -d '{"message": "How do I check cluster health?"}'

# Backups
curl http://localhost:8000/api/backups/
curl -X POST http://localhost:8000/api/backups/ \
  -H "Content-Type: application/json" \
  -d '{"name": "pre-upgrade", "backup_type": "full", "includes_database": true}'
```

### Wake Word API

```bash
# Projects
curl http://localhost:8000/api/ww/projects
curl -X POST http://localhost:8000/api/ww/projects \
  -H "Content-Type: application/json" \
  -d '{"name": "hey-alfred"}'

# Upload sample
curl -X POST "http://localhost:8000/api/ww/projects/1/samples?sample_type=positive" \
  -F "file=@sample.wav"

# Generate synthetic samples via TTS
curl -X POST http://localhost:8000/api/ww/projects/1/generate \
  -H "Content-Type: application/json" \
  -d '{"target_positive": 500, "target_negative": 200}'

# Train model
curl -X POST http://localhost:8000/api/ww/projects/1/train \
  -H "Content-Type: application/json" \
  -d '{"epochs": 50, "model_size": "small"}'

# Deploy model to satellites
curl http://localhost:8000/api/ww/deploy/targets
curl http://localhost:8000/api/ww/deploy/connectivity
```

### Test Runner API

```bash
# List available test suites
curl http://localhost:8000/api/tests

# Run a test suite (returns run_id immediately)
curl -X POST http://localhost:8000/api/tests/workspace/run

# List recent test runs
curl http://localhost:8000/api/tests/runs

# Get full output of a test run
curl http://localhost:8000/api/tests/runs/{run_id}
```

### WebSocket (real-time deployment progress & test output)

```javascript
const ws = new WebSocket('ws://localhost:8000/api/ws/');
ws.onmessage = (e) => console.log(JSON.parse(e.data));
ws.send(JSON.stringify({ subscribe: 'deployments' }));
ws.send(JSON.stringify({ subscribe: 'tests' }));
```

---

## Control Plane Quick Reference (port 8200)

The control plane provides cluster-wide monitoring APIs and bridges Zenoh events to WebSocket.

```bash
# Cluster status (Docker Swarm info)
curl http://localhost:8200/api/cluster/status

# All nodes from topology
curl http://localhost:8200/api/cluster/nodes

# Concurrent health check (all nodes)
curl http://localhost:8200/api/cluster/health

# Docker Swarm services
curl http://localhost:8200/api/services/
curl http://localhost:8200/api/services/stacks

# Event stream info
curl http://localhost:8200/api/events/info
```

### WebSocket (real-time cluster events from Zenoh)

```javascript
// All events
const ws = new WebSocket('ws://localhost:8200/api/events/stream');

// Filtered by topic
const ws = new WebSocket('ws://localhost:8200/api/events/stream?topics=alfred/speech,alfred/ai-functions');

ws.onmessage = (e) => {
  const event = JSON.parse(e.data);
  // { type: "cluster_event", topic: "alfred/speech/health/heartbeat", data: {...} }
};
```

---

## Agent Quick Reference

The agent runs on every cluster node with role-specific features.

### Build Per Node

```bash
cargo build --release -p alfred-agent --features speech           # alfred-speech
cargo build --release -p alfred-agent --features "ai,satellite"   # alfred-ai-functions
cargo build --release -p alfred-agent --features satellite        # alfred-kitchen, alfred-bedroom
cargo build --release -p alfred-agent --features db               # alfred-db
cargo build --release -p alfred-agent --features jetson           # alfred-jetson
```

### Run

```bash
alfred-agent --roles speech
alfred-agent --roles ai,satellite
alfred-agent --roles satellite
alfred-agent --roles db
```

### Health & Metrics (all nodes, port 9100)

```bash
curl http://<node-ip>:9100/health    # {"status":"ok","service":"alfred-agent","version":"..."}
curl http://<node-ip>:9100/metrics   # Prometheus text format
curl http://<node-ip>:9100/ping      # "pong"
```

---

## First-Time Setup Checklist

1. Create `alfred` user on all nodes: `alfred node create-user <hostname>` (repeat for each)
2. Check connectivity: `alfred check health`
3. Generate certificates: `alfred security generate-ca && alfred security generate-certs`
4. Distribute certificates: `alfred security distribute-certs`
5. Cross-compile all binaries (see Agent build commands above)
6. Distribute binaries: `alfred distribute`
7. Deploy configs: `alfred deploy configs`
8. Run phase levels 1-8: `alfred phase run-level 1` through `alfred phase run-level 8`
9. Create Docker secrets: `alfred security create-secrets`
10. Verify: `alfred check deployment && alfred audio verify-satellite && alfred mesh status`

## Tips

- Add `--verbose` to any CLI command for debug logging
- Add `--dry-run` to destructive commands to preview actions
- Always run `alfred backup create` before major changes
- Run `alfred check health` after any infrastructure changes
- The workstation WebSocket at `ws://localhost:8000/api/ws/` shows live deployment progress
- The control plane WebSocket at `ws://localhost:8200/api/events/stream` shows all Zenoh cluster events
