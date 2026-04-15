# Alfred — Detailed Operations Manual

Comprehensive reference for the four Rust applications that comprise the Alfred distributed AI home assistant.

## Table of Contents

- [System Architecture](#system-architecture)
  - [Application Overview](#application-overview)
  - [Data Flow: Voice Pipeline](#data-flow-voice-pipeline)
  - [Data Flow: Deployment Pipeline](#data-flow-deployment-pipeline)
  - [Data Flow: Monitoring Pipeline](#data-flow-monitoring-pipeline)
  - [Network Topology](#network-topology)
  - [Communication Protocols](#communication-protocols)
  - [Order of System Operations](#order-of-system-operations)
- [Configuration Reference](#configuration-reference)
- [Application 1: CLI (`alfred`)](#application-1-cli-alfred)
- [Application 2: Workstation (`alfred-workstation`)](#application-2-workstation-alfred-workstation)
- [Application 3: Control Plane (`alfred-control`)](#application-3-control-plane-alfred-control)
- [Application 4: Agent (`alfred-agent`)](#application-4-agent-alfred-agent)
- [Zenoh Topic Reference](#zenoh-topic-reference)
- [Database Schemas](#database-schemas)
- [Operational Workflows](#operational-workflows)
- [Troubleshooting](#troubleshooting)

---

## System Architecture

### Application Overview

Alfred consists of four Rust binaries that run across an 8-node edge computing cluster:

| Application | Binary | Port | Location | Database | Purpose |
|-------------|--------|------|----------|----------|---------|
| **CLI** | `alfred` | — | alfred-mgmt | — | Cluster management (SSH, Docker, certs, backups) |
| **Workstation** | `alfred-workstation` | 8000 | alfred-mgmt | SQLite | Deploy manager + wake word trainer + React frontend |
| **Control** | `alfred-control` | 8200 | alfred-mgmt | — | Cluster API + Zenoh-to-WebSocket event bridge |
| **Agent** | `alfred-agent` | 9100 | All 6 agent nodes | PostgreSQL (db role) | Per-node services: speech, AI, satellite, memory |

Three applications run on alfred-mgmt. The agent binary runs on every other node with role-specific feature flags compiled in.

### Data Flow: Voice Pipeline

This is the primary runtime flow — a user speaks, and Alfred responds.

```
┌─────────────────────────────────────────────────────────────────┐
│  1. CAPTURE                                                      │
│  Satellite agent (kitchen/bedroom/ai-functions)                  │
│  arecord → AudioChunk → broadcast channel                       │
│       ├──► Wakeword task (tract-onnx) ──► WakeWordDetection      │
│       └──► VAD task (energy-based) ──► Vec<i16> utterance        │
└─────────────────────┬───────────────────────┬───────────────────┘
                      │                       │
              Zenoh (JSON)             Zenoh (bincode)
     wake_word_detected            audio_utterance
                      │                       │
                      ▼                       ▼
┌─────────────────────────────────────────────────────────────────┐
│  2. TRANSCRIBE                                                   │
│  Speech agent (alfred-speech)                                    │
│  Pipeline state machine: Idle → Listening → Transcribing         │
│  Whisper task: Wyoming protocol → Whisper STT → transcript       │
└─────────────────────────────────┬───────────────────────────────┘
                                  │
                           Zenoh (JSON)
                       inference_request
                                  │
                                  ▼
┌─────────────────────────────────────────────────────────────────┐
│  3. REASON                                                       │
│  AI agent (alfred-ai-functions)                                  │
│  Zenoh bridge → search intent? → SearXNG query → context        │
│  Scheduler → Ollama bridge → HTTP to Jetson (Ollama)             │
│                                                                  │
│  Memory service (alfred-db agent): PostgreSQL + ChromaDB         │
│  Stores search results + conversation history                    │
└─────────────────────────────────┬───────────────────────────────┘
                                  │
                           Zenoh (JSON)
                       inference_result
                                  │
                                  ▼
┌─────────────────────────────────────────────────────────────────┐
│  4. SYNTHESIZE                                                   │
│  Speech agent (alfred-speech)                                    │
│  Pipeline: Processing → Synthesizing                             │
│  Piper task: Wyoming protocol → Piper TTS → audio               │
└─────────────────────────────────┬───────────────────────────────┘
                                  │
                          Zenoh (bincode)
                          tts_response
                                  │
                                  ▼
┌─────────────────────────────────────────────────────────────────┐
│  5. PLAYBACK                                                     │
│  Satellite agent (same satellite that detected wake word)        │
│  Transport task receives TTS → aplay subprocess → speaker        │
└─────────────────────────────────────────────────────────────────┘
```

**Latency profile:** In-process channels (nanoseconds) for intra-task communication; Zenoh pub/sub (1-5ms) for cross-node; Ollama inference (2-30s) dominates.

### Data Flow: Deployment Pipeline

```
┌──────────────────────┐     ┌─────────────────────────────┐
│  Browser (React UI)  │────►│  Workstation (port 8000)     │
│  deploy-manager SPA  │◄────│  POST /api/deployments/      │
│  WebSocket progress  │     │                              │
└──────────────────────┘     │  DeploymentOrchestrator      │
                             │    ├── PhaseExecutor          │
                             │    │    └── SSH to nodes      │
                             │    ├── SwarmManager (Docker)   │
                             │    └── BackupManager (SCP)    │
                             │                              │
                             │  SQLite: deployments,         │
                             │    phase_executions, nodes    │
                             └──────────────┬───────────────┘
                                            │
                             SSH to cluster nodes (phases)
                                            │
                    ┌───────────────────────┼───────────────────────┐
                    ▼                       ▼                       ▼
              alfred-speech          alfred-db              alfred-kitchen
              (phase scripts)     (pg_dumpall)          (systemctl restart)
```

**Alternatively, via CLI:**

```
┌──────────┐     SSH      ┌──────────────┐     SSH      ┌──────────────┐
│  alfred   │────────────►│  alfred-mgmt  │────────────►│  cluster     │
│  CLI      │             │  (local)      │             │  nodes       │
└──────────┘              └──────────────┘              └──────────────┘
```

Both the CLI and Workstation can manage deployments, but they use different mechanisms. The CLI runs shell commands via SSH directly. The Workstation runs phase scripts (`/opt/alfred/scripts/phaseN.sh`) with streaming output and progress parsing.

### Data Flow: Monitoring Pipeline

```
┌──────────────────┐         ┌────────────────────────┐
│  All agent nodes  │──Zenoh──►  alfred-control        │
│  (heartbeats,    │  pub/sub │  (port 8200)           │
│   events)        │         │                        │
└──────────────────┘         │  Zenoh subscriber       │
                             │    alfred/** wildcard   │
                             │          │              │
                             │          ▼              │
                             │  WebSocket bridge       │
                             │    /api/events/stream   │
                             └───────────┬─────────────┘
                                         │
                                    WebSocket
                                         │
                                         ▼
                             ┌───────────────────────┐
                             │  Browser / Dashboard   │
                             │  Real-time events      │
                             └───────────────────────┘
```

### Network Topology

```
                         ┌─────────────────────┐
                         │    192.168.8.0/24    │
                         │    Cluster Network   │
                         └─────────────────────┘
                                    │
        ┌───────────────────────────┼───────────────────────────┐
        │                           │                           │
  ┌─────┴─────┐              ┌──────┴──────┐             ┌──────┴──────┐
  │  .30 mgmt │              │  .20 jetson │             │  .31 speech │
  │ CLI+WS+CP │              │   Ollama    │             │ Whisper+    │
  │ Zenoh rtr │              │   (GPU)     │             │ Piper+agent │
  │ Nginx     │              └─────────────┘             └─────────────┘
  │ Swarm mgr │
  └─────┬─────┘
        │
  ┌─────┼─────────────────────────────────────────────────┐
  │     │                                                  │
  │  ┌──┴───────┐  ┌───────────┐  ┌───────────┐          │
  │  │ .32 db   │  │.33 gateway│  │.34 ai-func│          │
  │  │ PG+Chroma│  │  SearXNG  │  │ AI+sat    │          │
  │  └──────────┘  └───────────┘  └───────────┘          │
  │                                                        │
  │              ┌───────────┐  ┌───────────┐             │
  │              │.40 kitchen│  │.41 bedroom│             │
  │              │ satellite │  │ satellite │             │
  │              │ Pi Zero2W │  │ Pi Zero2W │             │
  │              └───────────┘  └───────────┘             │
  └────────────────────────────────────────────────────────┘

Ports:
  8000  — alfred-workstation (alfred-mgmt)
  8200  — alfred-control (alfred-mgmt)
  7447  — Zenoh router (alfred-mgmt)
  9100  — alfred-agent metrics (all agent nodes)
  11434 — Ollama API (alfred-jetson)
  5432  — PostgreSQL (alfred-db)
  8888  — SearXNG (alfred-gateway)
  8000  — ChromaDB (alfred-db)
  10300 — Wyoming Whisper (alfred-speech, localhost)
  10200 — Wyoming Piper (alfred-speech, localhost)
```

### Communication Protocols

| Protocol | Used Between | Purpose |
|----------|-------------|---------|
| **Zenoh pub/sub** | All agents ↔ all agents | Voice pipeline events, heartbeats, memory requests |
| **SSH** | CLI/Workstation → cluster nodes | Phase execution, health checks, file transfers |
| **SCP** | CLI/Workstation → cluster nodes | Binary distribution, backup transfers, cert distribution |
| **HTTP REST** | Browsers → Workstation/Control | Management APIs |
| **WebSocket** | Browsers → Workstation/Control | Real-time deployment progress / cluster events |
| **HTTP** | AI agent → SearXNG | Web search queries |
| **HTTP** | AI agent/Ollama bridge → Ollama | LLM inference |
| **HTTP** | DB agent → ChromaDB | Vector storage and search |
| **TCP** | Speech agent → Wyoming servers | STT/TTS protocol (local only) |
| **Docker API** | Workstation/Control → Docker daemon | Swarm management, service listing |
| **PostgreSQL** | DB agent → PostgreSQL | Conversation and memory storage |

### Order of System Operations

This section describes the complete startup order, from bare hardware to a fully operational cluster.

#### Phase 0: Prerequisites

1. All 8 Raspberry Pi / Jetson devices connected to 192.168.8.0/24 network
2. SSH access as `root` or a sudo-capable user to each node
3. Rust cross-compilation toolchain for `aarch64-unknown-linux-gnu`
4. Build workstation: `cargo build --release -p alfred-workstation`

#### Phase 1: Bootstrap (CLI on management node)

```bash
# Create the alfred user on all nodes
for node in alfred-mgmt alfred-jetson alfred-speech alfred-db \
            alfred-gateway alfred-ai-functions alfred-kitchen alfred-bedroom; do
    alfred node create-user $node
done

# Verify connectivity
alfred check health
```

#### Phase 2: Security Infrastructure

```bash
alfred security generate-ca        # Local: creates certs/ca/
alfred security generate-certs     # Local: creates certs/{hostname}/
alfred security distribute-certs   # SSH: copies to /etc/alfred/certs/
```

#### Phase 3: Build & Distribute Binaries

```bash
# Cross-compile all binaries
cargo build --release -p alfred-cli --target aarch64-unknown-linux-gnu
cargo build --release -p alfred-control --target aarch64-unknown-linux-gnu
cargo build --release -p alfred-workstation
cargo build --release -p alfred-agent --features speech --target aarch64-unknown-linux-gnu
cargo build --release -p alfred-agent --features "ai,satellite" --target aarch64-unknown-linux-gnu
cargo build --release -p alfred-agent --features satellite --target aarch64-unknown-linux-gnu
cargo build --release -p alfred-agent --features db --target aarch64-unknown-linux-gnu
cargo build --release -p alfred-agent --features jetson --target aarch64-unknown-linux-gnu

# Distribute to all nodes
alfred distribute
```

#### Phase 4: Infrastructure Deployment (via CLI phase DAG)

```bash
alfred phase run-level 1   # Base system setup on all nodes
alfred phase run-level 2   # Docker installation on alfred-mgmt
alfred phase run-level 3   # Swarm init, network, certs, DB, monitoring (parallel)
alfred phase run-level 4   # Logging + tracing stacks (parallel)
alfred phase run-level 5   # Application stacks (speech, AI, Jetson)
alfred phase run-level 6   # Agent + satellite + control deployment (parallel)
alfred phase run-level 7   # Nginx reverse proxy
alfred phase run-level 8   # Final validation
```

#### Phase 5: Secrets & Verification

```bash
alfred security create-secrets   # Docker Swarm secrets
alfred check deployment          # Verify all services running
alfred audio verify-satellite    # Verify satellite audio hardware
alfred mesh status               # Verify Zenoh mesh connectivity
alfred mesh test                 # Measure Zenoh latency
```

#### Phase 6: Steady-State Operations

At this point, the system is running:
- **alfred-workstation** on alfred-mgmt:8000 — web UI for deployments and wake word training
- **alfred-control** on alfred-mgmt:8200 — cluster API and real-time event streaming
- **alfred-agent** on each node — role-specific services communicating via Zenoh
- **Zenoh router** on alfred-mgmt:7447 — message bus connecting all agents
- **Docker Swarm** — container orchestration for supporting services

The voice pipeline is active: satellites listen for wake words, speech transcribes/synthesizes, AI reasons, memory stores context.

#### Application Startup Dependencies

```
Zenoh Router (alfred-mgmt:7447)     ◄── Must start first
    │
    ├── alfred-agent (all nodes)    ◄── Connect as Zenoh clients
    │       ├── satellite roles     ◄── Require audio hardware
    │       ├── speech role         ◄── Requires Wyoming Whisper+Piper
    │       ├── ai role             ◄── Requires Ollama (alfred-jetson)
    │       └── db role             ◄── Requires PostgreSQL + ChromaDB
    │
    ├── alfred-control              ◄── Subscribes to Zenoh alfred/**
    │
    └── alfred-workstation          ◄── SSH to nodes, Docker API local
```

**Independent of Zenoh:** The CLI tool and the Workstation's deploy/backup functionality work via SSH and Docker API, not Zenoh. They function even if the Zenoh mesh is down.

---

## Configuration Reference

### Config File Hierarchy

All four applications use the same layered configuration system:

| Priority | Source | Example |
|----------|--------|---------|
| 1 (highest) | `ALFRED_` env vars | `ALFRED_SSH__DEFAULT_USER=alfred` |
| 2 | `.env` file | `ALFRED_OLLAMA__HOST=http://192.168.8.20:11434` |
| 3 | App-specific TOML | `config/workstation.toml`, `config/agent.toml`, etc. |
| 4 | Common TOML | `config/common.toml` |
| 5 (lowest) | Compiled-in defaults | `#[serde(default)]` values |

Use double underscores (`__`) for nested env var keys.

### Shared Configuration (`config/common.toml`)

```toml
debug = false
dry_run = false
address_mode = "hostname"       # "hostname" or "ip"
cluster_network = "192.168.8.0/24"

[ssh]
default_user = "alfred"
timeout_seconds = 30
# key_path = "/home/alfred/.ssh/id_ed25519"

[zenoh]
mode = "client"
connect = ["tcp/192.168.8.30:7447"]

[ollama]
host = "http://192.168.8.20:11434"
model = "llama3.2:3b"
timeout_seconds = 120
```

### Workstation Configuration (`config/workstation.toml`)

```toml
database_url = "sqlite:alfred-workstation.db?mode=rwc"
bind_address = "0.0.0.0:8000"
data_dir = "data"
scripts_dir = "scripts"
# piper_tts_url = "http://192.168.8.31:10200"

[deploy]
phase_timeout_secs = 3600
max_output_bytes = 52428800     # 50 MB

[wakeword]
required_sample_rate = 16000
required_channels = 1
min_duration_ms = 300
max_duration_ms = 5000
min_peak_amplitude = 0.05
clipping_threshold = 0.95
```

### Control Configuration (`config/control.toml`)

```toml
bind_address = "0.0.0.0:8200"
```

### Agent Configuration (`config/agent.toml`)

```toml
metrics_port = 9100
heartbeat_interval_secs = 30

[satellite.audio]
sample_rate = 16000
channels = 1
chunk_size = 1280              # 80ms at 16kHz
noise_gate_threshold = 0.01
device = "default"             # ALSA device name
max_retries = 5
initial_backoff_secs = 1

[satellite.wakeword]
model_path = "/etc/alfred/models/wakeword.onnx"
threshold = 0.5
trigger_count = 3              # consecutive positive frames
refractory_frames = 50         # ~4 seconds cooldown

[satellite.vad]
energy_threshold = 0.02
frame_size = 320               # 20ms at 16kHz
min_speech_frames = 5
max_silence_frames = 30
max_buffer_seconds = 10

[speech]
pipeline_timeout_secs = 30
max_audio_buffer_seconds = 30

[speech.whisper]
host = "127.0.0.1"
port = 10300

[speech.piper]
host = "127.0.0.1"
port = 10200

[ai]
searxng_url = "http://192.168.8.33:8888"
search_enabled = true
search_max_results = 5
search_timeout_secs = 10
search_store_memory = true

[memory]
# postgres_url = "postgresql://alfred:alfred@192.168.8.32:5432/alfred"
# chromadb_url = "http://192.168.8.32:8000"
pool_max_connections = 5
pool_timeout_secs = 10
```

### Legacy Environment Variables (auto-migrated)

| Old | New |
|-----|-----|
| `ZENOH_MODE` | `ALFRED_ZENOH__MODE` |
| `ZENOH_CONNECT` | `ALFRED_ZENOH__CONNECT` |
| `AUDIO_DEVICE` | `ALFRED_SATELLITE__AUDIO__DEVICE` |
| `WAKEWORD_MODEL` | `ALFRED_SATELLITE__WAKEWORD__MODEL_PATH` |
| `WHISPER_HOST` | `ALFRED_SPEECH__WHISPER__HOST` |
| `WHISPER_PORT` | `ALFRED_SPEECH__WHISPER__PORT` |
| `PIPER_HOST` | `ALFRED_SPEECH__PIPER__HOST` |
| `PIPER_PORT` | `ALFRED_SPEECH__PIPER__PORT` |
| `DATABASE_URL` | `ALFRED_MEMORY__POSTGRES_URL` |
| `CHROMA_URL` | `ALFRED_MEMORY__CHROMADB_URL` |

### Authentication

Both Workstation and Control use the same auth mechanism:

- **Env var:** `ALFRED_API_KEYS` — comma-separated SHA256 hex hashes of raw API keys
- **Header:** `Authorization: Bearer <raw-key>`
- **Dev mode:** When `ALFRED_API_KEYS` is unset, auth is disabled

```bash
# Generate a key and its hash
KEY=$(openssl rand -hex 32)
HASH=$(echo -n "$KEY" | sha256sum | cut -d' ' -f1)
export ALFRED_API_KEYS="$HASH"
# Use: curl -H "Authorization: Bearer $KEY" http://localhost:8000/api/...
```

### CORS

Controlled by `ALFRED_ENV`:
- **Production** (default): Only allows origins from cluster manager IPs
- **Development** (`ALFRED_ENV=development`): Allows localhost:5173/5174/3000

---

## Application 1: CLI (`alfred`)

The unified command-line tool replacing ~17,300 lines of shell scripts. Runs on alfred-mgmt.

### Global Flags

| Flag | Description |
|------|-------------|
| `--verbose` | Debug-level logging (`alfred=debug`) |

### Startup Sequence

1. `migrate_legacy_env_vars()` — remap old env var names
2. `load_config_layered("config/common", "config/cli")` — load configuration
3. `init_topology(config.nodes)` — initialize cluster node map
4. `SshManager::new(&config.ssh)` — create SSH connection pool

### Command Reference

#### `alfred deploy <target> [--dry-run]`

Deploys compiled binaries and configuration files to cluster nodes.

**Targets:**

| Target | What It Does | Execution |
|--------|-------------|-----------|
| `control` | SCP `alfred-control` to alfred-mgmt, restart service | Sequential |
| `workstation` | `cargo build --release`, restart local service | Local |
| `agent` | SCP per-node agent binaries, restart services | Parallel (6 nodes) |
| `configs` | SCP config files from `BaseDesign/config/` | Sequential (8 nodes) |
| `all` | configs → control → agent → workstation | Sequential |

**Agent binary mapping:**

| Node | Feature Flags | Binary Suffix |
|------|---------------|---------------|
| alfred-speech | `speech` | `alfred-agent-speech` |
| alfred-ai-functions | `ai,satellite` | `alfred-agent-ai_satellite` |
| alfred-db | `db` | `alfred-agent-db` |
| alfred-jetson | `jetson` | `alfred-agent-jetson` |
| alfred-kitchen | `satellite` | `alfred-agent-satellite` |
| alfred-bedroom | `satellite` | `alfred-agent-satellite` |

Binaries are located at `target/{ALFRED_TARGET_TRIPLET}/release/` (default triplet: `aarch64-unknown-linux-gnu`).

```bash
alfred deploy all --dry-run    # Preview
alfred deploy agent            # Deploy agents only
alfred deploy configs          # Deploy configs only
```

#### `alfred distribute [--nodes <list>] [--dry-run]`

Copies pre-built binaries to nodes without restarting services. Every target node receives the `alfred` CLI binary; nodes with assigned roles also receive their specific binary (e.g., `alfred-control` for alfred-mgmt, `alfred-agent` for agent nodes).

```bash
alfred distribute                              # All nodes
alfred distribute --nodes alfred-mgmt,alfred-speech  # Specific nodes
alfred distribute --dry-run                    # Preview
```

#### `alfred phase <action> <number>`

Executes deployment phases from the 15-phase DAG.

**Actions:**

| Action | Description |
|--------|-------------|
| `run <N>` | Execute phase N (1-15) with steps running sequentially |
| `rollback <N>` | Reverse phase N (requires "yes" confirmation, 30s timeout) |
| `run-level <L>` | Execute all phases in level L (1-8) in parallel |

**Phase DAG:**

| Level | Phases | Description | Target Nodes |
|-------|--------|-------------|--------------|
| 1 | 1 | Base system setup | alfred-mgmt |
| 2 | 2 | Docker installation | alfred-mgmt |
| 3 | 3, 4, 5, 6, 7 | Swarm init, network, certs, DB, monitoring | mgmt, db |
| 4 | 8, 9 | Logging + tracing stacks | alfred-mgmt |
| 5 | 10 | Application stacks (speech, AI, Jetson) | speech, ai-func, jetson |
| 6 | 11, 12, 13 | Agent + satellite + control deployment | All agent nodes |
| 7 | 14 | Nginx reverse proxy | alfred-mgmt |
| 8 | 15 | Final validation (list nodes + services) | alfred-mgmt |

**Rollback support:** Phases 3-14 have rollback commands (Docker stack removal, service stop/disable). Phases 1, 2, 5, 15 have no rollback defined.

```bash
alfred phase run 3             # Run phase 3
alfred phase run-level 3       # Run phases 3,4,5,6,7 in parallel
alfred phase rollback 10       # Rollback phase 10 (confirmation required)
```

#### `alfred check <type>`

| Type | What It Checks | Method |
|------|---------------|--------|
| `health` | Ping + SSH connectivity for all 8 nodes | ICMP ping + SSH `echo ok` |
| `validate` | Kernel, memory, disk on each node | SSH `uname -a && free -h && df -h /` |
| `deployment` | Agent service + Docker container count per node | SSH `systemctl` + `docker ps` |

```bash
alfred check health
alfred check validate
alfred check deployment
```

#### `alfred security <action> [--dry-run]`

| Action | What It Does | SSH? | Dry-run? |
|--------|-------------|------|----------|
| `generate-ca` | Create self-signed CA (local `certs/ca/`) | No | No |
| `generate-certs` | Generate per-node TLS certs signed by CA | No | No |
| `distribute-certs` | SCP certs to `/etc/alfred/certs/` on each node | Yes | Yes |
| `create-secrets` | Create 4 Docker Swarm secrets on alfred-mgmt | Yes | Yes |
| `rotate-secrets` | Remove + recreate all 4 secrets | Yes | Yes |

**Docker secrets created:**

| Name | Length | Purpose |
|------|--------|---------|
| `alfred_postgres_password` | 32 | PostgreSQL password |
| `alfred_grafana_password` | 24 | Grafana admin password |
| `alfred_jwt_secret` | 48 | JWT signing key |
| `alfred_api_key` | 32 | API authentication key |

Secrets are passed via environment variables (not CLI arguments) to avoid `ps` exposure.

```bash
alfred security generate-ca
alfred security generate-certs
alfred security distribute-certs
alfred security create-secrets
alfred security rotate-secrets --dry-run
```

#### `alfred backup <action> [--dry-run]`

Manages PostgreSQL backups from alfred-db. Backups stored locally in `backups/` as `alfred_backup_{timestamp}.sql.gz`.

| Action | What It Does | Confirmation? | Dry-run? |
|--------|-------------|---------------|----------|
| `create` | `pg_dumpall \| gzip` on alfred-db, SCP to local | No | Yes |
| `restore` | Upload + validate + `psql` restore on alfred-db | Yes (30s) | Yes |
| `list` | List local backups sorted by date | No | No |
| `test` | Upload + gzip integrity + SQL content check | No | No |

**Restore validation steps:**
1. Gzip integrity check (`gunzip -t`)
2. SQL content validation (checks for PostgreSQL/CREATE/ALTER/COPY in header)
3. Actual restore via `gunzip -c | sudo -u postgres psql`

```bash
alfred backup create
alfred backup list
alfred backup test
alfred backup restore      # Requires "yes" confirmation
```

#### `alfred node <action> <hostname> [--dry-run]`

| Action | What It Does | Confirmation? | Dry-run? |
|--------|-------------|---------------|----------|
| `validate` | 6-point diagnostic (SSH, Docker, disk, memory, arch) | No | No |
| `reboot` | `sudo reboot` via SSH | No | No |
| `create-user` | Create `alfred` user with sudo,docker groups | No | Yes |
| `wipe` | Stop agent, leave Swarm, rm -rf Alfred data | Yes (30s) | Yes |

```bash
alfred node validate alfred-kitchen
alfred node reboot alfred-kitchen
alfred node create-user alfred-kitchen
alfred node wipe alfred-kitchen          # Requires "yes" confirmation
```

#### `alfred audio <action> [--dry-run]`

Operates on satellite nodes (alfred-ai-functions, alfred-kitchen, alfred-bedroom).

| Action | What It Does |
|--------|-------------|
| `detect-usb` | `arecord -l` — list USB audio devices |
| `test-quality` | Record 3s at 16kHz mono, show file size |
| `set-volumes` | Set capture 80%, speaker 70% via `amixer` |
| `verify-satellite` | Check reachability, agent status, `/dev/snd` |

```bash
alfred audio detect-usb
alfred audio test-quality
alfred audio set-volumes
alfred audio verify-satellite
```

#### `alfred mesh <action>`

Direct Zenoh operations (no SSH). Connects to `tcp/192.168.8.30:7447`.

| Action | What It Does |
|--------|-------------|
| `status` | Show own ZID, connected routers, discovered peers |
| `test` | 5-ping self-loopback latency test (2s timeout per ping) |

```bash
alfred mesh status
alfred mesh test
```

---

## Application 2: Workstation (`alfred-workstation`)

The deploy-manager and wake-word-trainer combined into a single binary. Serves React frontends and REST APIs on port 8000.

### AppState

```
AppState
├── db: SqlitePool              # SQLite (WAL mode, FK enforcement)
├── ssh: SshManager             # Per-host locking SSH
├── ollama: OllamaClient        # AI assistant chat
├── swarm: SwarmManager         # Docker API via bollard
├── orchestrator: DeploymentOrchestrator  # Phase-based deployments
├── tts: PiperTts               # TTS for synthetic sample generation
├── data_dir: PathBuf           # Audio samples, models, synthetic data
├── ws: ConnectionManager       # Broadcast WebSocket channels
└── wakeword_config: WakewordValidationConfig
```

### Startup Sequence

1. Migrate legacy env vars
2. Load `WorkstationConfig` from config files
3. Initialize cluster topology
4. Connect SQLite, enable WAL + foreign keys
5. Run migrations (001 initial schema, 002 rename has_audio_hat → has_audio_hw, 003 deployments index, 004 swarm tokens, 005 test runs)
6. Construct SSH, Ollama, Swarm, PhaseExecutor, PiperTts managers
7. Build router with all API routes + SPA fallback
8. Serve on configured bind address with graceful CTRL+C shutdown

### SPA Frontend

The React deploy-manager frontend is served from `static/deploy-manager/`:
- Static assets (`.js`, `.css`, `.woff2`) get `Cache-Control: max-age=31536000, immutable`
- HTML gets `Cache-Control: no-cache, must-revalidate`
- Unknown paths fall back to `index.html` (React Router support)
- Security headers: `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, CSP

### Complete API Reference

#### Health (unauthenticated)

| Method | Path | Response |
|--------|------|----------|
| GET | `/ping` | `{"status":"ok"}` |
| GET | `/api/health` | `{"status":"ok","version":"0.1.0"}` |

#### Cluster Management

| Method | Path | Description |
|--------|------|-------------|
| GET | `/api/cluster/status` | Node counts, online/offline summary |
| GET | `/api/cluster/nodes` | All nodes from DB |
| POST | `/api/cluster/nodes` | Create node (body: `CreateNode`) |
| GET | `/api/cluster/nodes/{hostname}` | Single node details |
| PATCH | `/api/cluster/nodes/{hostname}` | Update node fields |
| DELETE | `/api/cluster/nodes/{hostname}` | Delete node |
| POST | `/api/cluster/nodes/{hostname}/check` | SSH health check, updates DB |
| POST | `/api/cluster/nodes/{hostname}/ping` | ICMP ping only |
| POST | `/api/cluster/nodes/{hostname}/ssh-test` | SSH connection test only |
| POST | `/api/cluster/health-check` | Health check all nodes |
| POST | `/api/cluster/initialize` | Seed DB from compiled-in topology |

#### Deployments

| Method | Path | Description |
|--------|------|-------------|
| GET | `/api/deployments/phases` | All 15 phase definitions |
| GET | `/api/deployments/phases/order` | Execution levels with parallelization info |
| GET | `/api/deployments/active` | Current active deployment or "idle" |
| POST | `/api/deployments/validate` | Validate a deployment request (dry-run) |
| GET | `/api/deployments/` | List deployments (query: `?limit=20&offset=0&status=RUNNING`) |
| POST | `/api/deployments/` | Start full deployment (spawns background orchestrator) |
| POST | `/api/deployments/phase` | Run single phase |
| GET | `/api/deployments/{id}` | Deployment details + phase executions |
| GET | `/api/deployments/{id}/status` | Live progress (per-phase, per-node) |
| POST | `/api/deployments/{id}/cancel` | Cancel running deployment |
| POST | `/api/deployments/{id}/retry` | Retry failed deployment |
| GET | `/api/deployments/{id}/logs/{phase}/{node}` | Phase execution logs |

**Start deployment request:**
```json
{
  "name": "v2.0 rollout",
  "description": "Deploy new AI models",
  "phases": [10, 11, 12, 13],
  "node_overrides": {"10": ["alfred-speech"]}
}
```

**Validation rules:** Phase 2 override must include alfred-mgmt; phases 3-7 without phase 2 warns about missing swarm token; phase 10 without phases 3-7 warns about missing prerequisites.

#### Swarm

| Method | Path | Description |
|--------|------|-------------|
| GET | `/api/swarm/info` | Full Docker Swarm info |
| GET | `/api/swarm/status` | `{active: bool}` |
| GET | `/api/swarm/nodes` | Node count, managers, workers |
| GET | `/api/swarm/services` | All Docker Swarm services |
| GET | `/api/swarm/stacks` | Stack names from service labels |
| GET | `/api/swarm/networks` | All Docker networks |

#### Rollback

| Method | Path | Description |
|--------|------|-------------|
| GET | `/api/rollback/phases` | Phases with rollback commands |
| GET | `/api/rollback/stacks` | Stack names that can be rolled back |
| GET | `/api/rollback/history` | Last 20 rollback-type deployments |

#### Backups

| Method | Path | Description |
|--------|------|-------------|
| GET | `/api/backups/` | All backups (newest first) |
| GET | `/api/backups/stats` | `{total, completed}` counts |
| GET | `/api/backups/{id}` | Single backup details |
| POST | `/api/backups/` | Create backup record |
| POST | `/api/backups/{id}/restore` | Restore a completed backup |

#### AI Assistant

| Method | Path | Description |
|--------|------|-------------|
| POST | `/api/assistant/chat` | Chat with Ollama (deployment-focused system prompt) |

```json
{"message": "How do I check cluster health?", "history": []}
```

#### Test Runner

| Method | Path | Description |
|--------|------|-------------|
| GET | `/api/tests` | List 6 test suites with metadata (id, name, description, test_count) |
| POST | `/api/tests/{suite_id}/run` | Start cargo test as background process. 409 if already running |
| GET | `/api/tests/runs` | Last 50 test runs (id, suite_id, status, passed/failed/total, duration) |
| GET | `/api/tests/runs/{run_id}` | Single test run with full output |

**Test suites:** `workspace`, `zenoh-integration`, `audio-pipeline`, `memory-integration`, `search-inference`, `agent-all`

**WebSocket channel `"tests"`:** Subscribe via `{"subscribe":"tests"}`. Messages: `test_started`, `test_output` (per line), `test_finished` (with passed/failed/total/duration).

#### Settings & Logs

| Method | Path | Description |
|--------|------|-------------|
| GET | `/api/settings/` | `{app_name, app_version, dry_run}` |
| GET | `/api/logs/deployments` | Last 20 deployment records |

#### Wake Word — Projects & Samples

| Method | Path | Description |
|--------|------|-------------|
| GET | `/api/ww/projects` | List projects with sample counts |
| POST | `/api/ww/projects` | Create project (`{name, description}`) |
| GET | `/api/ww/projects/{id}` | Project details + all samples |
| PATCH | `/api/ww/projects/{id}` | Update project name/description |
| DELETE | `/api/ww/projects/{id}` | Delete project + all samples/files |
| GET | `/api/ww/projects/{id}/samples` | List samples (`?sample_type=positive`) |
| POST | `/api/ww/projects/{id}/samples` | Upload WAV (`multipart/form-data`, `?sample_type=positive`) |
| GET | `/api/ww/samples/{id}/audio` | Download WAV file |
| GET | `/api/ww/samples/{id}/validate` | Re-validate WAV quality |
| DELETE | `/api/ww/samples/{id}` | Delete sample + file |

**WAV validation:** 16kHz, mono, 300-5000ms duration, peak amplitude > 0.05, clipping warning > 0.95.

#### Wake Word — Training

| Method | Path | Description |
|--------|------|-------------|
| POST | `/api/ww/projects/{id}/train` | Start training (background task) |
| GET | `/api/ww/projects/{id}/training-status` | Check training progress |
| GET | `/api/ww/training/requirements` | Check torch/ort availability |

**Training request:**
```json
{
  "epochs": 50,
  "batch_size": 32,
  "learning_rate": 0.001,
  "val_split": 0.2,
  "sensitivity": "balanced",
  "model_size": "small"
}
```

**Model architectures:** `tiny` (1 layer, 64 hidden), `small` (1 layer, 128 hidden), `medium` (2 layers, 128 hidden). Uses PyTorch for training, exports to ONNX for inference.

#### Wake Word — Generation, Testing, Library, Deployment

| Method | Path | Description |
|--------|------|-------------|
| POST | `/api/ww/projects/{id}/generate` | Generate synthetic samples via Piper TTS |
| GET | `/api/ww/projects/{id}/generate/status` | Check generation progress |
| GET | `/api/ww/tts/status` | Check Piper TTS availability |
| GET | `/api/ww/testing/runtime` | Check ONNX Runtime availability |
| GET | `/api/ww/models` | List trained models |
| GET | `/api/ww/models/{id}` | Model details (accuracy, FAR, FRR) |
| GET | `/api/ww/library/stats` | `{total_models, total_size_bytes}` |
| GET | `/api/ww/deploy/targets` | Satellite deploy targets (3 nodes) |
| GET | `/api/ww/deploy/connectivity` | SSH test each deploy target |
| GET | `/api/ww/deployments` | Last 50 model deployments |

**Generation request:**
```json
{
  "target_positive": 500,
  "target_negative": 200,
  "base_tts_count": 20,
  "speaker_ids": [0, 1],
  "length_scales": [0.85, 0.9, 0.95, 1.0, 1.05, 1.1, 1.15]
}
```

### WebSocket Protocol

Connect to `ws://localhost:8000/api/ws/`. On connection, server sends:
```json
{"type": "connected", "message": "Alfred Workstation WebSocket"}
```

**Subscribe to channels:**
```json
{"subscribe": "deployments"}
{"subscribe": "progress"}
{"subscribe": "logs"}
{"subscribe": "tests"}
{"subscribe": "deployment:some-uuid"}
```

**Deployment progress messages:**
```json
{
  "type": "deployment:progress",
  "deployment_id": "uuid",
  "status": "running",
  "overall_percent": 45.0,
  "current_phase": 3,
  "current_phase_name": "Jetson Setup",
  "message": "Step 2/5: Installing packages"
}
```

### Deployment Orchestrator

- **Concurrency:** Only one active deployment at a time (enforced via `Arc<RwLock>`)
- **Overall timeout:** 4 hours
- **Phase execution:** SSH to nodes running `/opt/alfred/scripts/phaseN.sh` with streaming output
- **Progress parsing:** Regex patterns `[PROGRESS] N%` and `Step N/M: description`
- **Swarm token:** Phase 2 captures the Docker Swarm join token; subsequent phases consume it
- **Cancellation:** `handle.abort()` on the background task, updates DB to `CANCELLED`

---

## Application 3: Control Plane (`alfred-control`)

Pure API server running on alfred-mgmt:8200. No database, no SPA frontend. Bridges Zenoh cluster events to WebSocket clients.

### AppState

```
AppState
├── docker: Docker           # bollard Docker client (local socket)
├── ssh: SshManager          # Per-host locking SSH
└── zenoh: zenoh::Session    # Zenoh client session
```

### Startup Sequence

1. Migrate legacy env vars
2. Load `ControlConfig` from config files
3. Initialize cluster topology
4. Connect to Docker daemon (local socket)
5. Create SSH manager
6. Create Zenoh session (connects to `tcp/192.168.8.30:7447`)
7. Build router with all API routes
8. Serve on 0.0.0.0:8200 with graceful CTRL+C shutdown

### Complete API Reference

#### Health (unauthenticated)

| Method | Path | Response |
|--------|------|----------|
| GET | `/ping` | `{"status":"ok"}` |
| GET | `/api/health` | `{"status":"ok","version":"0.1.0"}` |

#### Cluster (authenticated)

| Method | Path | Description |
|--------|------|-------------|
| GET | `/api/cluster/status` | Docker Swarm info: `{swarm_active, containers, images, nodes, managers}` |
| GET | `/api/cluster/nodes` | All nodes from cluster topology (in-memory, no DB) |
| GET | `/api/cluster/health` | Concurrent SSH ping of all 8 nodes |

#### Services (authenticated)

| Method | Path | Description |
|--------|------|-------------|
| GET | `/api/services/` | Docker Swarm services: `[{id, name, replicas}]` |
| GET | `/api/services/stacks` | Unique stack names from service labels |

#### Events (authenticated)

| Method | Path | Description |
|--------|------|-------------|
| GET | `/api/events/info` | Static JSON describing the event stream |
| GET | `/api/events/stream` | **WebSocket** — real-time Zenoh event bridge |

### Zenoh-to-WebSocket Bridge

The `/api/events/stream` endpoint upgrades to WebSocket and bridges all Zenoh events matching `alfred/**`.

**Optional topic filter:** `?topics=alfred/speech,alfred/ai-functions` — only forward events whose topic starts with one of the specified prefixes (must start with `alfred/`).

**Message format:**
```json
{
  "type": "cluster_event",
  "topic": "alfred/speech/health/heartbeat",
  "data": {"hostname": "alfred-speech", "role": "speech", "uptime_seconds": 3600},
  "timestamp": "2026-04-05T12:00:00Z"
}
```

If the Zenoh payload is not valid JSON, `data` is the raw string.

**Connection lifecycle:**
- Welcome message: `{"type":"connected","message":"Alfred cluster event stream","topics":["alfred/**"]}`
- 5-second send timeout per message (stale clients disconnected)
- Client text messages logged but no action taken
- Graceful close attempted on send failure

### How Control Differs from Workstation

| Aspect | Workstation (8000) | Control (8200) |
|--------|-------------------|----------------|
| Database | SQLite (deployments, nodes, samples, models) | None |
| Frontend | React SPA | None (API only) |
| Docker | Swarm info + service listing | Swarm info + service listing |
| SSH | Phase execution, backups, model deployment | Health pings only |
| Zenoh | Not connected | Subscribes to `alfred/**`, bridges to WebSocket |
| Deployment | Full orchestrator with progress tracking | No deployment capability |
| Wake word | Full training/generation/deployment pipeline | No wake word capability |
| Purpose | Build & deploy the cluster | Monitor the running cluster |

---

## Application 4: Agent (`alfred-agent`)

Per-node binary with compile-time feature flags and runtime role selection. Each role spawns independent tokio tasks communicating via typed channels.

### Roles and Feature Flags

| Role | Feature | Node | Build Command |
|------|---------|------|---------------|
| `speech` | `--features speech` | alfred-speech | `cargo build -p alfred-agent --features speech` |
| `ai` | `--features ai` | alfred-ai-functions | `cargo build -p alfred-agent --features "ai,satellite"` |
| `satellite` | `--features satellite` | kitchen, bedroom, ai-func | `cargo build -p alfred-agent --features satellite` |
| `db` | `--features db` | alfred-db | `cargo build -p alfred-agent --features db` |
| `jetson` | `--features jetson` | alfred-jetson | `cargo build -p alfred-agent --features jetson` |

### Startup Sequence (all roles)

1. Migrate legacy env vars
2. Parse CLI args (`--roles`, `--config`, `--metrics-port`)
3. Validate no duplicate roles
4. Load `AgentConfig` from config files
5. Initialize cluster topology
6. Create shared `Arc<zenoh::Session>`
7. Create shutdown broadcast channel
8. Spawn metrics HTTP server (port 9100)
9. Spawn heartbeat publisher (every 30s)
10. For each role: spawn `role::run()` with shutdown receiver
11. Await CTRL+C, send shutdown signal, await all tasks

### Shared Services (all roles)

**Metrics/Health HTTP (port 9100):**

| Path | Response |
|------|----------|
| GET `/metrics` | Prometheus text format |
| GET `/health` | `{"status":"ok","service":"alfred-agent","version":"..."}` |
| GET `/ping` | `"pong"` |

**Zenoh Heartbeat** (every 30s):
- Topic: `alfred/{hostname}/health/heartbeat`
- Payload: `{hostname, role, uptime_seconds, memory_used_mb, memory_total_mb, services_healthy, services_unhealthy}`

### Role: Speech

**Tasks spawned:** 4 (pipeline, whisper, piper, metrics)

**Pipeline state machine:**
```
Idle ──(wake word)──► Listening ──(VAD complete)──► Transcribing
                                                         │
                                              (Whisper STT)
                                                         │
                                                         ▼
Speaking ◄──(Piper TTS)── Synthesizing ◄──(AI response)── Processing
    │                                                        │
    └──────────────────► Idle ◄──(timeout any state)─────────┘
```

**Inter-task channels:**
```
pipeline ──mpsc──► whisper (WhisperRequest)
pipeline ──mpsc──► piper (PiperRequest)
whisper/piper ──mpsc──► pipeline (PipelineEvent)
```

**Whisper task:** Connects to Wyoming Whisper (TCP 127.0.0.1:10300). Sends AudioStart → AudioChunk → AudioStop, receives Transcript.

**Piper task:** Connects to Wyoming Piper (TCP 127.0.0.1:10200). Sends Synthesize, receives AudioStart → AudioChunk(s) → AudioStop. Output: 22050 Hz PCM.

**Prometheus metrics:** `stt_requests_total`, `stt_duration_seconds`, `tts_requests_total`, `tts_duration_seconds`, `pipeline_active_sessions`, `audio_chunks_processed_total`.

### Role: AI

**Tasks spawned:** 4 (zenoh_inference_bridge, scheduler, bridge, metrics)

**Data flow:**
```
Zenoh subscriber ──► Search intent? ──► SearXNG query
       │                                     │
       ▼                                     ▼
   Scheduler ──mpsc──► Ollama Bridge ──HTTP──► Ollama (Jetson)
       │                     │
       │                oneshot reply
       │                     │
       ▼                     ▼
   Zenoh publish        Memory store (if search was performed)
   inference_result     via Zenoh to db agent
```

**Search intent detection** (case-insensitive regex patterns):
- "search for", "look up", "what is the latest", "current news"
- "find information about", "who is", "how do I"
- Question word + temporal indicator (today, now, recent, 2025, 2026)
- Direct URL mention (`https?://`)

**SearXNG integration:** HTTP GET `{searxng_url}/search?q={query}&format=json`. Results formatted as numbered context, injected as system message to Ollama.

**Prometheus metrics:** `inference_requests_total`, `inference_duration_seconds`, `inference_queue_depth`, `search_requests_total`, `search_hits_total`, `search_failures_total`.

### Role: Satellite

**Tasks spawned:** 5 (audio, wakeword, vad, transport, playback)

**Data flow:**
```
arecord ──► AudioChunk (broadcast)
                ├──► Wakeword (tract-onnx) ──mpsc──► Transport ──Zenoh──► Speech
                └──► VAD (energy-based) ──mpsc──► Transport ──Zenoh──► Speech

Zenoh (TTS response) ──► Transport ──mpsc──► Playback (aplay)
```

**Audio capture:** `arecord -D {device} -f S16_LE -r 16000 -c 1 -t raw` subprocess. Broadcasts `AudioChunk` to both wakeword and VAD tasks.

**Wakeword detection:** Loads ONNX model via `tract-onnx`. Requires `trigger_count` (default 3) consecutive frames above `threshold` (default 0.5). After detection, enters `refractory_frames` (default 50, ~4s) cooldown period.

**VAD state machine:**
- `Silence` → (energy > threshold for `min_speech_frames`) → `Speech`
- `Speech` → (energy < threshold for `max_silence_frames`) → flush utterance → `Silence`
- Overflow protection: force-flush after `max_buffer_seconds` (default 10s)

**Playback:** Receives TTS audio via Zenoh, spawns `aplay -D {device} -f S16_LE -r {sample_rate} -c 1 -t raw`, writes PCM to stdin.

### Role: DB (Memory Service)

**Tasks spawned:** 1 (memory server with 4 Zenoh subscribers)

**Storage:**
- PostgreSQL: `conversations` (chat history) + `memories` (knowledge store)
- ChromaDB: Vector embeddings for semantic search (fallback: PostgreSQL `ILIKE`)

**Zenoh operations:**

| Topic | Operation |
|-------|-----------|
| `alfred/db/memory/chat_request` | Load history → ChromaDB context → Ollama chat → store response |
| `alfred/db/memory/store` | Insert into PostgreSQL + ChromaDB add |
| `alfred/db/memory/search` | ChromaDB query (or ILIKE fallback) |
| `alfred/db/memory/delete` | PostgreSQL delete + ChromaDB delete |

**Chat flow:** User message → store in `conversations` → load last 20 messages → query ChromaDB for relevant memories → build Ollama prompt with context → get response → store assistant response.

### Role: Jetson

Minimal role — runs only shared metrics/health and heartbeat. No role-specific tasks (Ollama runs as a Docker container separately).

### Multi-Role Concurrency

When `--roles ai,satellite` is specified (alfred-ai-functions node):
- Both roles spawn their tasks independently
- They share one `Arc<zenoh::Session>` but have separate internal channels
- The satellite publishes events that travel via Zenoh to alfred-speech, not consumed locally by the AI role
- Heartbeat publishes combined role string: `"ai+satellite"`

---

## Zenoh Topic Reference

All topics use the namespace `alfred/{node}/{service}/{event}`.

### Voice Pipeline Topics

| Topic | Direction | Serialization | Message Type |
|-------|-----------|---------------|--------------|
| `alfred/{sat}/satellite/wake_word_detected` | Satellite → Speech | JSON | `WakeWordEvent` |
| `alfred/{sat}/satellite/audio_utterance` | Satellite → Speech | **bincode** | `AudioUtterance` |
| `alfred/{sat}/satellite/tts_response` | Speech → Satellite | **bincode** | `TtsResponse` |
| `alfred/ai-functions/bridge/inference_request` | Speech → AI | JSON | `InferenceRequest` |
| `alfred/ai-functions/bridge/inference_result` | AI → Speech | JSON | `InferenceResult` |

### Memory Service Topics

| Topic | Direction | Serialization | Message Type |
|-------|-----------|---------------|--------------|
| `alfred/db/memory/chat_request` | Any → DB | JSON | `MemoryChatRequest` |
| `alfred/db/memory/chat_response` | DB → Requester | JSON | `MemoryChatResponse` |
| `alfred/db/memory/store` | AI → DB | JSON | `MemoryStoreRequest` |
| `alfred/db/memory/search` | Any → DB | JSON | `MemorySearchRequest` |
| `alfred/db/memory/search_response` | DB → Requester | JSON | `MemorySearchResponse` |
| `alfred/db/memory/delete` | Any → DB | JSON | `MemoryDeleteRequest` |

### System Topics

| Topic | Direction | Serialization | Message Type |
|-------|-----------|---------------|--------------|
| `alfred/{node}/health/heartbeat` | All agents → Control | JSON | `HealthHeartbeat` |
| `alfred/**` | All → Control WebSocket | — | Wildcard subscription |

**Serialization strategy:** JSON for metadata/control messages; bincode for audio payloads (avoids 4-6x size inflation from JSON's `Vec<u8>` → number array encoding).

---

## Database Schemas

### Workstation SQLite

**Deploy Manager tables:**

| Table | Primary Key | Purpose |
|-------|------------|---------|
| `nodes` | `hostname TEXT` | Cluster node inventory |
| `deployments` | `id TEXT (UUID)` | Deployment records |
| `phase_executions` | `id TEXT (UUID)` | Per-phase, per-node execution logs |
| `backups` | `id TEXT (UUID)` | Backup records |
| `backup_schedules` | `id TEXT (UUID)` | (Defined, not actively used) |
| `audit_logs` | `id TEXT (UUID)` | (Defined, not actively used) |
| `test_runs` | `id TEXT (UUID)` | Test runner execution results |

**Wake Word tables:**

| Table | Primary Key | Purpose |
|-------|------------|---------|
| `wake_words` | `id INTEGER` | Wake word projects |
| `samples` | `id INTEGER` | Audio samples per project |
| `trained_models` | `id INTEGER` | Trained model records |
| `ww_deployments` | `id INTEGER` | Model deployment history |

### Agent PostgreSQL (DB role, alfred-db)

| Table | Primary Key | Purpose |
|-------|------------|---------|
| `conversations` | `id BIGSERIAL` | Chat history per session |
| `memories` | `id BIGSERIAL` | Knowledge store with JSONB metadata |

---

## Operational Workflows

### Routine Code Update

```bash
# 1. Backup
alfred backup create

# 2. Build changed binaries
cargo build --release -p alfred-agent --features speech --target aarch64-unknown-linux-gnu

# 3. Preview deployment
alfred deploy agent --dry-run

# 4. Deploy
alfred deploy agent

# 5. Verify
alfred check deployment
```

### Secret Rotation

```bash
alfred backup create
alfred security rotate-secrets
alfred deploy all              # Restart services to pick up new secrets
alfred check deployment
```

### Adding a New Node

```bash
# 1. Bootstrap
alfred node create-user new-node
alfred node validate new-node

# 2. Security
alfred security generate-certs
alfred security distribute-certs

# 3. Deploy
alfred distribute --nodes new-node
alfred check health
```

### Recovering from Failed Deployment

```bash
# 1. Diagnose
alfred check health
alfred check deployment

# 2. Rollback specific phases
alfred phase rollback 10    # Remove application stacks
alfred phase rollback 11    # Stop agents

# 3. Restore database if needed
alfred backup test
alfred backup restore

# 4. Re-deploy
alfred deploy all
```

### Wake Word Model Development Cycle

```bash
# 1. Create project
curl -X POST http://localhost:8000/api/ww/projects -d '{"name":"hey-alfred"}'

# 2. Upload real audio samples
curl -X POST "http://localhost:8000/api/ww/projects/1/samples?sample_type=positive" -F "file=@hey-alfred-1.wav"

# 3. Generate synthetic samples
curl -X POST http://localhost:8000/api/ww/projects/1/generate \
  -d '{"target_positive":500,"target_negative":200}'

# 4. Train model
curl -X POST http://localhost:8000/api/ww/projects/1/train \
  -d '{"epochs":50,"model_size":"small","sensitivity":"balanced"}'

# 5. Check training status
curl http://localhost:8000/api/ww/projects/1/training-status

# 6. Verify deploy targets are reachable
curl http://localhost:8000/api/ww/deploy/connectivity

# 7. Deploy model to satellites (via workstation deployer)
# Model is SCPed to each satellite and service is restarted
```

### Monitoring the Cluster in Real-Time

```bash
# CLI: quick health snapshot
alfred check health
alfred check deployment
alfred mesh status

# WebSocket: continuous event stream
wscat -c 'ws://localhost:8200/api/events/stream'
# Or filtered:
wscat -c 'ws://localhost:8200/api/events/stream?topics=alfred/speech,alfred/satellite'

# WebSocket: deployment progress
wscat -c 'ws://localhost:8000/api/ws/'
# Send: {"subscribe":"deployments"}
```

---

## Troubleshooting

### SSH Connection Failures

```bash
alfred --verbose check health      # Debug-level logging
alfred node validate <hostname>    # 6-point diagnostic
```

Common causes: SSH key not deployed (`ssh-copy-id`), user doesn't exist (`alfred node create-user`), firewall blocking port 22.

### Agent Not Starting

```bash
alfred check deployment                                    # Is it running?
alfred node validate <hostname>                            # Is the node healthy?
ssh alfred@<ip> journalctl -u alfred-agent --no-pager -n 50  # Check logs
```

Common causes: Missing ONNX model file (satellite), Zenoh router unreachable, missing config file.

### Voice Pipeline Not Working

Check each component in order:

```bash
# 1. Satellites capturing audio?
alfred audio detect-usb
alfred audio test-quality

# 2. Agents running?
alfred check deployment

# 3. Zenoh mesh connected?
alfred mesh status
alfred mesh test

# 4. Check speech agent logs
ssh alfred@192.168.8.31 journalctl -u alfred-agent -n 50

# 5. Check AI agent logs
ssh alfred@192.168.8.34 journalctl -u alfred-agent -n 50

# 6. Is Ollama reachable?
curl http://192.168.8.20:11434/api/tags
```

### Docker Swarm Issues

```bash
# Via CLI
alfred phase run 15             # Lists nodes and services

# Via Control API
curl http://localhost:8200/api/cluster/status
curl http://localhost:8200/api/services/
curl http://localhost:8200/api/services/stacks

# Re-initialize Swarm (destructive)
alfred phase rollback 3
alfred phase run 3
```

### Database Issues

```bash
alfred backup test               # Verify backup integrity
alfred backup list               # List available backups
alfred backup restore            # Restore (confirmation required)
```

### Zenoh Mesh Problems

```bash
alfred mesh status               # Show routers and peers
alfred mesh test                 # Latency test

# Check router on alfred-mgmt
ssh alfred@192.168.8.30 systemctl status zenoh-router

# Monitor events
wscat -c 'ws://localhost:8200/api/events/stream'
```

### Workstation Deploy Failures

```bash
# Check via API
curl http://localhost:8000/api/deployments/active
curl http://localhost:8000/api/deployments/<id>/status

# Check via WebSocket
# Connect to ws://localhost:8000/api/ws/ and subscribe to deployments

# Cancel stuck deployment
curl -X POST http://localhost:8000/api/deployments/<id>/cancel

# Retry
curl -X POST http://localhost:8000/api/deployments/<id>/retry
```

---

## Phase Reference (Complete)

| Phase | Level | Target Node(s) | Description | Rollback? |
|-------|-------|-----------------|-------------|-----------|
| 1 | 1 | alfred-mgmt | Base system setup (apt update/upgrade, base packages) | No |
| 2 | 2 | alfred-mgmt | Docker installation, user group | No |
| 3 | 3 | alfred-mgmt | Docker Swarm initialization | Yes |
| 4 | 3 | alfred-mgmt | Overlay network creation | Yes |
| 5 | 3 | alfred-mgmt | Certificate verification | No |
| 6 | 3 | alfred-db | Database data directories + stack | Yes |
| 7 | 3 | alfred-mgmt | Monitoring directories + stack | Yes |
| 8 | 4 | alfred-mgmt | Logging stack | Yes |
| 9 | 4 | alfred-mgmt | Tracing stack | Yes |
| 10 | 5 | speech, ai-func, jetson | Application stacks | Yes |
| 11 | 6 | speech, ai-func, db, jetson | Agent service deployment | Yes |
| 12 | 6 | kitchen, bedroom | Satellite agent deployment | Yes |
| 13 | 6 | alfred-mgmt | Control plane deployment | Yes |
| 14 | 7 | alfred-mgmt | Nginx reverse proxy stack | Yes |
| 15 | 8 | alfred-mgmt | Final validation (list nodes + services) | No |
