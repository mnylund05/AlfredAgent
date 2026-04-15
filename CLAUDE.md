# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project Overview

Alfred is a distributed AI home assistant running on an 8-node edge computing cluster (192.168.8.0/24). The system is written in Rust.

- **Rust workspace** (`crates/`) — 7 crates: 3 libs + 4 binaries.
- **Built frontends** (`static/`) — Pre-built React apps served at runtime by alfred-workstation.

## Rust Workspace

### Build Commands
```bash
cargo check --workspace              # Type-check all crates
cargo test --workspace               # Run all tests across 7 crates
cargo build --release -p alfred-workstation  # Build workstation binary
cargo build -p alfred-agent --features speech  # Build agent with speech role
cargo build -p alfred-agent --features "ai,satellite"  # Build agent with AI + satellite roles
cargo build -p alfred-agent --features all     # Build agent with all roles
```

### Crate Layout
```
crates/
├── alfred-common/      # Lib: cluster topology, SSH, Ollama, Zenoh, config, DB
├── alfred-web/         # Lib: axum SPA serving, WebSocket, CORS, health, error handling
├── alfred-wyoming/     # Lib: Wyoming voice protocol (tagged enum events, async I/O)
├── alfred-workstation/ # Bin: deploy-manager + wake-word combined (port 8000)
├── alfred-agent/       # Bin: per-node cluster agent (feature-flagged roles)
├── alfred-control/     # Bin: cluster control plane (port 8200, runs on alfred-mgmt)
└── alfred-cli/         # Bin: unified CLI replacing all shell scripts
```

### alfred-workstation
Single binary serving both deployment manager and wake word creator on port 8000. Module structure:
- `deploy/core/` — Orchestrator, phase executor, phase definitions (15-phase DAG), swarm, backup, rollback
- `deploy/api/` — Cluster, deployments, swarm, rollback, assistant, backups, logs, settings, tests (test runner)
- `wakeword/core/` — Audio processing, augmentation, training (tch), inference (ort), TTS, deployer
- `wakeword/api/` — Samples, training, library, deployment, generation
- `db/` — SQLite models and migrations for both apps

Key type: `AppState` in `main.rs` holds db pool, SSH manager, Ollama client, orchestrator, swarm manager, TTS client, data dir, and WebSocket manager.

### alfred-agent
Feature-flagged roles: `speech`, `ai`, `satellite`, `db`, `jetson`. Supports multi-role via `--roles ai,satellite`. Build per-node:
```bash
cargo build --release -p alfred-agent --features speech           # for alfred-speech
cargo build --release -p alfred-agent --features satellite        # for Pi Zero 2W satellites
cargo build --release -p alfred-agent --features "ai,satellite"   # for alfred-ai-functions (AI + satellite)
cargo build --release -p alfred-agent --features db               # for alfred-db
```
Each role spawns its services as tokio tasks with mpsc channels (zero serialization). Multiple roles run concurrently when specified (e.g., `alfred-agent --roles ai,satellite`).

### alfred-cli
Binary name: `alfred`. Subcommands: deploy, phase, check, security, backup, node, audio, distribute, mesh.

### Key Dependencies
- **axum 0.8** — Web framework (workstation, control, agent API)
- **sqlx 0.8** — Database (SQLite for workstation, PostgreSQL for memory service)
- **bollard 0.18** — Docker API client
- **zenoh 1.7** — Cluster messaging (replaces MQTT + RabbitMQ). Router on alfred-mgmt:7447, all agents connect as TCP clients. See `alfred_common::zenoh_ipc`
- **tch 0.17** — PyTorch training (optional, workstation only)
- **ort 2.0.0-rc.12** — ONNX Runtime inference (workstation, AI nodes). Requires `std` + `download-binaries` + `tls-rustls` features. `Session::run()` takes `&mut self`.
- **tract-onnx 0.21** — Lightweight ONNX inference (Pi Zero 2W satellites)
- **russh 0.46** — SSH (common crate, fallback to `ssh` CLI)
- **rcgen 0.13** — X.509 certificate generation (CLI)

## Deployment Orchestration (Phase DAG)

15 phases grouped into 8 execution levels. Phases within a level run in parallel:
1. Phase 1 (all nodes) → 2. Phase 2 (swarm init) → 3. Phases 3-7 (worker nodes) → 4. Phases 8-9 (satellites) → 5. Phase 10 (stack deploy) → 6. Phases 11-13 (memory prep) → 7. Phase 14 (memory deploy) → 8. Phase 15 (validation)

Phase 2 captures the Docker Swarm join token; phases 3-7 and 9 consume it.

## Cluster Topology

Single source of truth: `alfred-common/src/cluster_topology.rs`. Default nodes are compiled-in via `default_nodes()` and can be overridden via `[[nodes]]` entries in `config/common.toml`. Topology is initialized once at startup via `init_topology()` from loaded config.

| Node | IP | Role | Rust Binary |
|------|-----|------|------------|
| alfred-mgmt | .30 | Manager | alfred-control + alfred-cli |
| alfred-jetson | .20 | Worker | alfred-agent --features jetson |
| alfred-speech | .31 | Worker | alfred-agent --features speech |
| alfred-db | .32 | Worker | alfred-agent --features db |
| alfred-gateway | .33 | Worker | SearXNG search engine |
| alfred-ai-functions | .34 | Worker | alfred-agent --features "ai,satellite" |
| alfred-kitchen | .40 | Satellite | alfred-agent --features satellite |
| alfred-bedroom | .41 | Satellite | alfred-agent --features satellite |

## Configuration

### TOML Config Files

Configuration is layered per-binary with a shared common file. Loading priority (highest wins):
1. `ALFRED_` env vars (use `__` separator for nesting, e.g. `ALFRED_SSH__DEFAULT_USER`)
2. Binary-specific TOML (e.g., `config/agent.toml`)
3. Common TOML (`config/common.toml`)
4. Compiled-in `#[serde(default)]` values

```
config/
├── common.toml        # Shared: SSH, Zenoh, Ollama, cluster topology
├── workstation.toml   # Deploy manager + wake word settings
├── agent.toml         # Per-node agent: audio, speech, AI, memory, satellite
├── control.toml       # Control plane: bind address
└── cli.toml           # CLI: placeholder (inherits from common)
```

Config is loaded via `alfred_common::config::load_config_layered()`.

### Key Environment Variables
- `ALFRED_SSH__DEFAULT_USER=alfred` — SSH user
- `ALFRED_OLLAMA__HOST`, `ALFRED_OLLAMA__MODEL` — AI assistant config
- `ALFRED_DRY_RUN=true` — Dry-run mode
- `ALFRED_SATELLITE__AUDIO__DEVICE=default` — ALSA device name for satellite audio capture
- `ALFRED_ZENOH__CONNECT=tcp/192.168.8.30:7447` — Zenoh router endpoint
- `ALFRED_ZENOH__MODE=client` — Zenoh session mode
- `ALFRED_MEMORY__POSTGRES_URL` — PostgreSQL URL for memory service
- `ALFRED_MEMORY__CHROMADB_URL` — ChromaDB URL for vector search

## Zenoh IPC

Zenoh router runs on alfred-mgmt (192.168.8.30:7447). All agents connect as TCP clients via `alfred_common::zenoh_ipc::create_session()`. Topic namespace: `alfred/{node}/{service}/{event}`.

- **Publish topics** (`topics::publish::*`) — Concrete key expressions (no wildcards)
- **Subscribe topics** (`topics::subscribe::*`) — Wildcard patterns for subscribers
- Session is created once at startup and shared via `Arc<zenoh::Session>` across all tasks
- Cross-node messages use JSON serialization via `serialize_message()`/`deserialize_message()`
- In-process communication stays on mpsc channels (nanosecond latency vs ~1-5ms for Zenoh)

## Key Patterns

- SSH operations go through `alfred_common::ssh::SshManager` (per-host locking, never direct `ssh` calls)
- Node topology from `alfred_common::cluster_topology::CLUSTER_NODES`, never hardcoded
- All API routes return `Result<Json<T>, AppError>` using `alfred_web::error::AppError`
- Frontend served as SPA via `alfred_web::spa::serve_spa()` with index.html fallback
- Agent inter-task communication uses typed `mpsc` channels (zero serialization, nanosecond latency)
- Cross-node communication uses Zenoh pub/sub via `alfred_common::zenoh_ipc`
- Wyoming voice protocol uses tagged enum events (`#[serde(tag = "type")]`) with async reader/writer and size-limited headers/payloads
- Satellite audio pipeline: `broadcast::channel<AudioChunk>` → wakeword + VAD consumers → `mpsc` to transport → Zenoh
- Speech pipeline: Zenoh events → pipeline task ↔ whisper/piper via `mpsc` with `PipelineEvent` replies
- Memory service: Zenoh subscribers for chat/store/search/delete → PostgreSQL + ChromaDB (fallback to text search)
- Multi-role agent: `--roles ai,satellite` runs both role task sets concurrently; all satellites use USB audio (configured via `ALFRED_SATELLITE__AUDIO__DEVICE` env var)
- AI inference with web search: intent detection → SearXNG query → prompt augmentation with system context → results stored in memory service
