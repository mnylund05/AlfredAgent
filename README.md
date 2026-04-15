# Alfred: A Distributed AI Home Assistant

## What Is Alfred?

Alfred is a privacy-first, locally-hosted AI home assistant built on an 8-node edge computing cluster. Every piece of intelligence — speech recognition, language model inference, text-to-speech, memory retrieval — runs on hardware you own, inside your home network. No audio leaves your walls. No queries touch a cloud API. No corporation has a transcript of your conversations.

The system is written in Rust and compiled into four binaries that distribute across the cluster. Each binary is purpose-built for its hardware: a management workstation for orchestration and model training, a per-node agent whose capabilities are selected at compile time, a control plane for live cluster visibility, and a CLI for administration. Together, they form a voice assistant pipeline where you speak to a room satellite, and the cluster collaboratively transcribes, reasons, remembers, and responds — all within your local network.

---

## The Cluster: Eight Nodes, One Network

Alfred runs on a collection of single-board computers and AI accelerators connected over a private `192.168.8.0/24` subnet. Each node has a fixed IP address, a defined role, and a Rust binary tailored to its job. Here is the full topology:

| Node | IP Address | Hardware | Role |
|------|------------|----------|------|
| **alfred-mgmt** | 192.168.8.30 | Raspberry Pi 5 (8GB) | Cluster manager: Docker Swarm leader, monitoring stack, Zenoh router |
| **alfred-jetson** | 192.168.8.20 | NVIDIA Jetson Orin Nano | GPU-accelerated LLM inference via Ollama and CUDA |
| **alfred-speech** | 192.168.8.31 | Raspberry Pi 5 + Hailo-10H | Speech-to-text (Whisper) and text-to-speech (Piper) with NPU acceleration |
| **alfred-db** | 192.168.8.32 | Raspberry Pi 5 (8GB) | PostgreSQL database, ChromaDB vector store, memory service |
| **alfred-gateway** | 192.168.8.33 | Raspberry Pi 5 | SearXNG self-hosted metasearch engine for web search augmented AI inference |
| **alfred-ai-functions** | 192.168.8.34 | Raspberry Pi 5 + Hailo-10H + USB Audio | AI function acceleration (40 TOPS NPU), secondary inference, room satellite |
| **alfred-kitchen** | 192.168.8.40 | Pi Zero 2W + USB Audio | Room satellite: always-on microphone, speaker, wake word detection |
| **alfred-bedroom** | 192.168.8.41 | Pi Zero 2W + USB Audio | Room satellite: always-on microphone, speaker, wake word detection |

This topology is defined once, in code, as a static `CLUSTER_NODES` map inside the `alfred-common` library. Every binary in the system reads from this single source of truth — no IP addresses are hardcoded elsewhere, and adding a new node means adding one entry to this map.

---

## How Voice Flows Through the System

To understand Alfred's architecture, it helps to trace what happens when someone says the wake word in a room. The pipeline crosses multiple nodes and multiple communication layers, but from the user's perspective, it is a seamless conversation.

### Step 1: Audio Capture (Satellite)

The Pi Zero 2W in your kitchen runs `alfred-agent` compiled with the `satellite` feature. At startup, it opens the ALSA audio device via an `arecord` subprocess, capturing 16 kHz mono PCM audio in 80-millisecond chunks. A noise gate zeroes out silence (threshold 0.01 amplitude), and a `broadcast::channel` fans each chunk to two consumers running as concurrent Tokio tasks: the wake word detector and the voice activity detector (VAD).

### Step 2: Wake Word Detection (Satellite)

The wake word detector loads a custom ONNX model using `tract-onnx` — a lightweight inference library chosen specifically because it runs efficiently on the Pi Zero 2W's limited ARM Cortex-A53 processor, unlike the heavier ONNX Runtime used on more capable nodes. Each audio chunk is transformed into spectral features and fed through the model. When the confidence score exceeds the configured threshold for a required number of consecutive frames (the "trigger count"), the detector publishes a `WakeWordEvent` over Zenoh, including the satellite name, model ID, confidence, and timestamp.

### Step 3: Utterance Collection (Satellite)

Simultaneously, the voice activity detector monitors the same audio stream. Once a wake word is detected, the VAD begins buffering audio. It tracks the energy envelope to determine when the speaker has stopped talking, then packages the complete utterance — sample rate, channel count, raw PCM bytes, duration — into an `AudioUtterance` message and publishes it over Zenoh.

### Step 4: Speech-to-Text (Speech Node)

On `alfred-speech`, the agent runs with the `speech` feature enabled. Its pipeline task subscribes to all wake word and utterance events across the cluster (using Zenoh wildcard subscriptions like `alfred/*/satellite/wake_word_detected`). When an utterance arrives, the pipeline enters its "Transcribing" state and sends a `WhisperRequest` to the Whisper task over a typed `mpsc` channel. The Whisper task connects to a Wyoming-protocol Whisper server over TCP, sends the audio using the length-prefixed binary protocol, and receives a transcript back. This transcript is forwarded to the pipeline via a one-shot reply channel — no serialization needed, since both tasks run in the same process.

### Step 5: LLM Inference (AI Node)

The pipeline publishes an `InferenceRequest` over Zenoh with the transcript text, the originating satellite, and a request ID. On `alfred-ai-functions`, the agent's `ai` role has a Zenoh inference bridge that receives these requests. Before routing to inference, the bridge runs regex-based intent detection on the prompt. If search intent is detected (e.g., "search for...", "what is the latest...", questions with temporal keywords like "today" or "2026"), the bridge queries SearXNG on `alfred-gateway` for relevant web results, formats them as numbered context, and creates an `OllamaWithContext` request that prepends the search results as a system message. If no search intent is found, a regular `Ollama` request is created. The scheduler routes the request to the Ollama bridge, which calls the Ollama API running on `alfred-jetson` over HTTP. The Jetson processes the prompt using its CUDA GPU, and the response flows back: Ollama returns it to the bridge, which publishes an `InferenceResult` over Zenoh. When a web search was performed, the search results and AI response are also stored in the memory service for future retrieval.

### Step 6: Text-to-Speech (Speech Node)

Back on `alfred-speech`, the pipeline receives the inference result, enters its "Synthesizing" state, and sends a `PiperRequest` to the Piper task. This task connects to a Wyoming-protocol Piper server, sends the text, and receives synthesized PCM audio. The pipeline wraps this audio in a `TtsResponse` message targeted at the originating satellite and publishes it over Zenoh.

### Step 7: Playback (Satellite)

The satellite's transport task subscribes to TTS responses addressed to it. When the audio arrives, it plays through the USB audio speaker. The user hears Alfred's response in the same room where they asked their question.

### Communication Layers

This pipeline uses two distinct communication mechanisms, chosen for their performance characteristics:

- **Within a process (same node):** Typed `mpsc` channels carry Rust structs directly between Tokio tasks. There is no serialization — the data moves as a pointer handoff with nanosecond latency. The pipeline-to-Whisper and pipeline-to-Piper communication paths use this approach.

- **Between nodes (cross-cluster):** Zenoh pub/sub carries JSON-serialized messages over TCP with approximately 1–5 millisecond latency. All cross-node coordination — wake word events, audio utterances, inference requests, TTS responses, health heartbeats — flows through Zenoh.

Zenoh replaced the earlier MQTT broker and RabbitMQ message queue. The gateway node (`alfred-gateway`) has been repurposed to run SearXNG, a self-hosted metasearch engine that provides web search capabilities for AI inference. A single Zenoh router runs on `alfred-mgmt`, and every agent connects to it as a TCP client at startup. The topic namespace follows the convention `alfred/{node}/{service}/{event}`, and subscribers can use wildcards to listen across all nodes (e.g., `alfred/*/satellite/wake_word_detected`).

---

## The Four Binaries

### alfred-workstation: Deployment Manager and Wake Word Creator

This is the most complex binary in the system. It runs on your development machine (or any workstation with network access to the cluster) and serves a web interface on port 8000 with two major applications.

#### Deployment Orchestration

Alfred's cluster requires coordinated setup across all eight nodes — Docker Swarm initialization, per-node service installation, stack deployment, database preparation, and end-to-end validation. The deployment system models this as a 15-phase directed acyclic graph (DAG) grouped into 8 execution levels:

| Level | Phases | What Happens |
|-------|--------|-------------|
| 1 | Phase 1 | **Pre-installation** on all 8 nodes simultaneously: OS updates, package installation, Docker setup, user accounts, firewall rules |
| 2 | Phase 2 | **Swarm manager initialization** on alfred-mgmt: creates the Docker Swarm and captures the join token that downstream phases need |
| 3 | Phases 3–7 | **Worker node setup** in parallel: Jetson CUDA drivers, speech NPU configuration, database installation, gateway elimination verification, AI functions NPU setup. Each phase consumes the Swarm join token to join the cluster |
| 4 | Phases 8–9 | **Satellite setup**: Phase 8 configures AI functions node with USB audio and satellite capabilities; Phase 9 configures kitchen and bedroom satellites with USB audio |
| 5 | Phase 10 | **Stack deployment**: deploys the full Docker Swarm service stack to the cluster |
| 6 | Phases 11–13 | **Memory preparation** in parallel: pulls embedding models to the Jetson, sets up PostgreSQL schemas on the database node, deploys the memory service configuration to the AI node |
| 7 | Phase 14 | **Memory stack deployment**: deploys the memory service stack once all prerequisites are ready |
| 8 | Phase 15 | **Pipeline validation**: end-to-end test of the complete voice pipeline from satellite to response |

The orchestrator creates a deployment record in SQLite, spawns the execution as a background Tokio task, and streams progress updates over WebSocket. Each phase runs on its target nodes via SSH (managed by `SshManager` with per-host locking to prevent overwhelming the small devices). The web frontend shows real-time progress for every phase on every node, with drill-down into execution logs.

The system supports partial deployments (run a single phase), cancellation of running deployments, retry of failed phases, and full rollback to a previous state.

A backup manager can snapshot the cluster state before deployment — running `pg_dumpall` on the database node via SSH and copying configuration files locally — so you can restore to a known-good state if something goes wrong.

#### Wake Word Model Training

The second half of the workstation binary is a complete machine learning pipeline for creating custom wake word detection models. This is how you teach Alfred to respond to any phrase you choose — "Hey Alfred," "Computer," or anything else — by training a neural network on audio samples.

**Sample Collection:** The web interface lets you upload audio recordings of the wake word (positive samples) and background speech or noise (negative samples). Each sample is stored with metadata: label, speaker identity, sample rate, and duration.

**Synthetic Data Generation:** To augment limited real recordings, the system connects to a Piper TTS server to synthesize the wake word in different voices and speaking styles. These synthetic samples are mixed with background noise at various levels to create diverse training data.

**Data Augmentation:** During training, samples are transformed on-the-fly to improve model robustness:
- Time stretching (±10%) to handle different speaking speeds
- Pitch shifting (±2 semitones) to handle vocal variation
- Background noise injection at randomized levels
- Temporal cutout (masking random time segments)
- Spectral cutout (masking random frequency bands)

**Model Training:** The training engine uses `tch` (Rust bindings to libtorch) to build and train a small neural network. Three architecture sizes are available:
- **Tiny:** 1 layer, 64 hidden units — for the most constrained devices
- **Small:** 1 layer, 128 hidden units — balanced
- **Medium:** 2 layers, 128 hidden units — highest accuracy

A sensitivity parameter controls the trade-off between false positives and false negatives by weighting the binary cross-entropy loss. "High sensitivity" (weight 1.0) catches more wake words but may trigger on similar-sounding phrases; "high precision" (weight 10.0) rarely false-triggers but may miss quiet or mumbled wake words.

Training progress, loss curves, and validation metrics (accuracy, precision, recall, F1 score) stream to the frontend in real time. When training completes, the model is exported from PyTorch format to ONNX for deployment.

**Testing and Deployment:** Trained models can be tested against held-out samples directly in the web interface, showing per-sample confidence scores and aggregate accuracy. Once validated, the deployment system SCP-copies the ONNX model file to the target satellite nodes.

#### API Surface

The workstation exposes a comprehensive REST API:

- **Cluster:** `GET /cluster/status`, `/cluster/nodes`, `/cluster/health` — cluster overview and node reachability
- **Deployments:** `GET/POST /deployments`, `POST /deployments/phase`, `GET /deployments/{id}/status`, `POST /deployments/{id}/cancel`, `POST /deployments/{id}/retry`, `GET /deployments/{id}/logs/{phase}/{node}` — full deployment lifecycle
- **Phases:** `GET /phases`, `/phases/order` — phase definitions and execution grouping
- **Swarm:** Docker Swarm service management
- **Rollback:** `GET /rollback/status`, `POST /rollback/execute`
- **Backups:** `POST /backups/create`, `POST /backups/restore`, `GET /backups/list`
- **Assistant:** Ollama-powered conversational AI interaction
- **Logs and Settings:** deployment log retrieval and configuration management
- **Test Runner:** `GET /api/tests` (list suites), `POST /api/tests/{suite_id}/run` (run suite), `GET /api/tests/runs` (recent runs), `GET /api/tests/runs/{run_id}` (full output) — trigger and monitor `cargo test` runs from the browser with real-time WebSocket output streaming
- **Samples:** `POST /api/ww/samples/upload`, `GET /api/ww/samples`, `DELETE /api/ww/samples/{id}` — audio sample management
- **Training:** `POST /api/ww/training/train`, `GET /api/ww/training/status`, `GET /api/ww/training/metrics`, `GET /api/ww/training/requirements`
- **Testing:** `POST /api/ww/testing/test`, `GET /api/ww/testing/results`
- **Model Library:** `GET /api/ww/library/models`, `GET /api/ww/library/models/{id}` — trained model inventory
- **Model Deployment:** `POST /api/ww/deployment/deploy`, `GET /api/ww/deployment/status`, `DELETE /api/ww/deployment/{id}`
- **TTS Generation:** `POST /api/ww/generation/synthesize`, `GET /api/ww/generation/voices`

---

### alfred-agent: The Universal Node Binary

Rather than maintaining separate binaries for each type of node in the cluster, Alfred compiles a single `alfred-agent` crate with Rust feature flags that activate different roles at compile time. This means the speech node, AI node, database node, satellite nodes, and Jetson node all run the same crate — but each is compiled with only the capabilities it needs.

```bash
cargo build --release -p alfred-agent --features speech           # for alfred-speech
cargo build --release -p alfred-agent --features satellite        # for Pi Zero 2W satellites
cargo build --release -p alfred-agent --features "ai,satellite"   # for alfred-ai-functions (AI + satellite)
cargo build --release -p alfred-agent --features db               # for alfred-db
cargo build --release -p alfred-agent --features jetson           # for alfred-jetson
```

Every agent, regardless of role, connects to the Zenoh router at startup and begins publishing health heartbeats — hostname, role, uptime, memory usage, and the list of healthy and unhealthy services. A metrics HTTP server on port 9100 exposes Prometheus-format instrumentation data.

#### Speech Role

The speech agent runs a state-machine pipeline that transitions through: **Idle** → **Listening** → **Transcribing** → **Processing** → **Synthesizing** → **Speaking**. It coordinates three Tokio tasks via `mpsc` channels:

- The **pipeline task** subscribes to Zenoh for wake word and utterance events, manages state transitions, and routes work to the other tasks.
- The **Whisper task** handles speech-to-text by connecting to a Wyoming-protocol Whisper server over TCP.
- The **Piper task** handles text-to-speech by connecting to a Wyoming-protocol Piper server over TCP.

Both the Whisper and Piper tasks communicate with the pipeline through typed request/reply channels — the request carries the audio or text plus a one-shot reply sender, so the pipeline can `await` the result without any shared mutable state.

#### Satellite Role

The satellite agent runs on room-facing nodes with USB audio hardware. On the Pi Zero 2W devices (512 MB RAM, quad-core ARM Cortex-A53), it runs as the sole role. On more capable hardware like alfred-ai-functions, it runs alongside other roles (e.g., `--roles ai,satellite`). Its design reflects the constraints of the smallest target:

- **Audio capture** runs as an external `arecord` process (avoiding the complexity of in-process ALSA bindings) and feeds chunks through a `broadcast::channel` to multiple consumers.
- **Wake word detection** uses `tract-onnx` instead of the heavier `ort` (ONNX Runtime), because tract is a pure-Rust inference engine with no C++ dependencies and a smaller memory footprint.
- **Voice activity detection** monitors energy levels to determine speech boundaries, buffering audio between wake word detection and silence.
- **Transport** publishes events over Zenoh and subscribes to targeted TTS responses for local playback.

#### AI Role

The AI agent receives inference requests from the Zenoh mesh and routes them through a scheduler to the appropriate backend. The primary path is the **Ollama bridge**, which calls the Ollama HTTP API on the Jetson node. An optional **Hailo bridge** (gated behind an additional `hailo` feature flag) can route specific workloads to the local Hailo-10H NPU for hardware-accelerated inference. On alfred-ai-functions, this role runs alongside the satellite role (`--roles ai,satellite`), since the node has USB audio hardware for room presence.

##### Internet Search

When an inference request arrives, the Zenoh bridge runs regex-based intent detection on the prompt before routing it to the scheduler. Patterns like "search for...", "look up...", "what is the latest...", question words combined with temporal keywords ("today", "now", "2026"), and direct URL mentions trigger a web search. The bridge queries a self-hosted SearXNG metasearch engine running on `alfred-gateway` (192.168.8.33:8888), formats the top results as a numbered system context with titles, URLs, and snippets, and creates an `OllamaWithContext` request that prepends this context to the user's prompt. If the search fails or returns no results, the request falls back to a regular Ollama call. After successful search-augmented inference, the search results and AI response are stored in the memory service via Zenoh for future retrieval.

#### Memory/Database Role

The memory agent provides a persistent conversation memory and knowledge retrieval service. It subscribes to four Zenoh topics:

- **Chat requests:** Queries that may draw on conversation history. The agent retrieves relevant past interactions from PostgreSQL, includes them as context in an Ollama prompt, and publishes the response.
- **Store requests:** New information to remember. Stored in PostgreSQL with vector embeddings generated via ChromaDB for later semantic search.
- **Search requests:** Semantic similarity queries against stored memories. Uses ChromaDB vector search when available, with a text-based fallback.
- **Delete requests:** Removal of specific memory entries.

This gives Alfred a persistent, searchable memory across conversations — it can recall what you told it last week, connect related topics across different conversations, and forget specific information on request.

#### Jetson Role

The Jetson agent currently publishes health heartbeats and metrics. The GPU inference workload runs through Ollama as a separate process, and the agent monitors its availability.

---

### alfred-control: The Cluster Control Plane

Running on `alfred-mgmt` (port 8200), the control plane provides a real-time view of the entire cluster. Its most distinctive feature is the **event bridge**: a WebSocket endpoint that subscribes to the Zenoh wildcard `alfred/**` (all events from all nodes) and forwards them to connected browser clients as JSON messages. This means you can open the control plane dashboard and watch, in real time, as wake words are detected, utterances flow through the pipeline, inference requests are processed, and health heartbeats arrive from every node.

The control plane also provides:

- **Cluster status:** Docker Swarm state, container and image counts, manager and worker node counts.
- **Node listing:** All nodes from the topology with their roles, IPs, and current reachability (via SSH ping).
- **Service management:** Docker service listing, inspection, and log retrieval via the bollard Docker API client.
- **Health monitoring:** Active health checking of all nodes with aggregated status.

---

### alfred-cli: The Administration Tool

The `alfred` CLI replaces approximately 17,300 lines of shell scripts with a structured, type-safe command interface. Its subcommands cover the full lifecycle of cluster administration:

| Command | Purpose |
|---------|---------|
| `alfred deploy {control,workstation,agent,configs,all}` | Compile Rust binaries and distribute them to cluster nodes. Supports `--dry-run` for previewing actions without execution |
| `alfred phase {run,rollback} <N>` | Execute or roll back individual deployment phases |
| `alfred check {health,validate,deployment}` | Verify node reachability, validate cluster configuration, or inspect deployment state |
| `alfred security {generate-ca,generate-certs,distribute-certs,create-secrets,rotate-secrets}` | PKI management: generate a certificate authority, issue node certificates (using `rcgen` for X.509 generation), distribute them via SCP, create Docker secrets, and rotate credentials |
| `alfred backup {create,restore,list,test}` | Cluster backup management: PostgreSQL dumps, configuration snapshots, restoration, and validation |
| `alfred node {wipe,create-user,validate,reboot} <hostname>` | Individual node management: factory reset, user account provisioning, configuration validation, and remote reboot |
| `alfred audio {detect-hat,test-quality,set-volumes,verify-satellite}` | Audio hardware management: detect USB audio devices, test recording/playback quality, configure ALSA mixer volumes, and validate satellite audio pipelines |
| `alfred distribute [--nodes <list>]` | Binary distribution: push compiled binaries to all nodes or a comma-separated subset |
| `alfred mesh {status,test}` | Zenoh mesh diagnostics: show connected peers, test latency and throughput between nodes |

All commands use the shared `SshManager` for remote operations (with per-host locking) and read node information from the cluster topology — no hostnames or IP addresses need to be typed manually.

---

## Shared Libraries

### alfred-common: The Foundation

Every binary in the system depends on `alfred-common`. It provides:

- **Cluster topology:** The static `CLUSTER_NODES` map with helper functions (`get_node_ip()`, `get_nodes_by_role()`, `resolve_address()`, `all_hostnames()`) that make it impossible to reference a non-existent node.
- **Configuration:** A layered config system using the `config` crate that merges environment variables (`ALFRED_` prefix) → `.env` file → `config.toml` → built-in defaults. Configuration structs (`BaseConfig`, `SshConfig`, `OllamaConfig`) are deserialized via Serde.
- **SSH management:** The `SshManager` provides `run_command()`, `run_command_stream()`, `scp_to()`, `test_connection()`, `is_service_active()`, `restart_service()`, and `ping()` — all with per-host locking (a `RwLock<HashMap<hostname, Mutex>>`) that serializes operations to prevent overwhelming Pi Zero 2W nodes with concurrent SSH sessions.
- **Ollama client:** An async HTTP client for the Ollama API supporting `list_models()`, `chat()` (single response), `chat_stream()` (streaming via NDJSON parsing), `generate()`, `pull_model()`, and `is_available()`.
- **Zenoh IPC:** Session creation, topic constants (separate publish and subscribe namespaces, with wildcards only in subscribe patterns), and typed message structs (`WakeWordEvent`, `AudioUtterance`, `TranscriptEvent`, `TtsResponse`, `InferenceRequest`, `InferenceResult`, `HealthHeartbeat`, and the four memory message types) with JSON serialization helpers.
- **Database utilities:** Connection pool creation for both SQLite (WAL mode, NORMAL sync, 5 connections) and PostgreSQL (10 connections), with automatic parent directory creation for SQLite files.
- **Error types:** A unified `AlfredError` enum covering all failure modes (unknown node, SSH timeout, Ollama unavailable, Zenoh failure, database error, etc.) with conversion traits for ergonomic `?` propagation.

### alfred-web: The HTTP Layer

Shared web infrastructure used by the workstation, control plane, and agent API servers:

- **SPA serving:** `serve_spa(static_dir)` creates an Axum router that serves static files from a directory with `index.html` fallback for client-side routing. If the directory doesn't exist, it logs a warning and returns an empty router — the binary still starts, just without a frontend.
- **WebSocket management:** A `ConnectionManager` that maintains named broadcast channels (e.g., "deployments", "tests", "cluster") and per-deployment subscription channels. The workstation uses this to stream deployment progress and test runner output to all connected browser tabs.
- **Error handling:** `AppError` wraps HTTP status codes with structured JSON error responses, and provides constructors for common cases (`not_found()`, `bad_request()`, `internal()`, `conflict()`). It converts automatically from `AlfredError` and `anyhow::Error`, so API handlers can use the `?` operator freely.
- **CORS and health:** Production CORS configuration (derived from cluster topology) and `/ping` + `/api/health` endpoints.

### alfred-wyoming: The Voice Protocol

The Wyoming protocol is the wire format used by Whisper (speech-to-text) and Piper (text-to-speech) servers. Alfred's implementation defines:

- **Event types:** A tagged enum (`WyomingEvent`) covering the full protocol: `AudioStart`, `AudioChunk`, `AudioStop`, `Transcript`, `Synthesize`, `VoiceStarted`, `VoiceStopped`, `RunSatellite`, `RunPipeline`, `Detection`, and `Info`. Audio data is base64-encoded in the JSON layer.
- **Wire format:** Length-prefixed JSON headers followed by optional binary payloads, read and written over async TCP streams. Header size is capped at 64 KB to prevent malformed data from exhausting memory.
- **Async I/O:** `read_event()` and `write_event()` functions work with any `AsyncReadExt`/`AsyncWriteExt` implementor, making them usable over TCP, Unix sockets, or any other async transport.

---

## Technology Decisions and Their Rationale

**Why Rust?** The satellites run on Pi Zero 2W devices with 512 MB of RAM. Python's baseline memory consumption and garbage collector pauses are a poor fit for real-time audio processing on this hardware. Rust's zero-cost abstractions, lack of garbage collection, and predictable latency make it possible to run wake word detection, VAD, and audio streaming within the tight memory budget.

**Why Zenoh instead of MQTT/RabbitMQ?** The earlier architecture required a dedicated gateway node running two separate message brokers. Zenoh provides pub/sub, request/reply, and queryable storage in a single protocol with a peer-to-peer mesh topology. One router on the management node replaces two broker services and an entire hardware node. Topic-based routing with wildcard subscriptions provides all the flexibility the system needs.

**Why feature flags instead of separate binaries?** Maintaining seven separate agent binaries (one per node role) would mean seven `Cargo.toml` files, seven sets of dependencies, and seven places to update shared logic. A single crate with feature flags means shared code stays shared, the dependency tree is unified, and adding a new role means adding a feature rather than a new crate.

**Why two ONNX runtimes?** The Pi Zero 2W cannot run ONNX Runtime (it requires more memory and native library dependencies than the device can support). `tract-onnx` is a pure-Rust alternative that trades some inference speed for dramatically lower resource requirements. The workstation and AI nodes use the full `ort` (ONNX Runtime) for maximum performance; the satellites use `tract-onnx` for compatibility.

**Why typed channels instead of Zenoh for intra-process communication?** When the speech pipeline sends audio to the Whisper task on the same node, there is no reason to serialize to JSON, send through a router, and deserialize again. A Rust `mpsc` channel moves data as a pointer handoff — no allocation, no serialization, nanosecond latency. Cross-node communication pays the serialization cost because it must; intra-process communication avoids it entirely.

---

## Database Architecture

The system uses two database engines for different purposes:

**SQLite** (on the workstation) stores deployment records, phase execution logs, audio samples, trained model metadata, model deployment history, and test run results. It runs in WAL (Write-Ahead Logging) mode with NORMAL synchronous writes for a balance of durability and performance. Migrations are embedded in the binary and run automatically at startup.

**PostgreSQL** (on alfred-db) stores conversation memories, user knowledge, and context data for the memory service. ChromaDB runs alongside it as a vector database for semantic similarity search — when you ask Alfred "what did we talk about regarding the garden last week?", it uses embedding vectors to find semantically related memories rather than relying on keyword matching. If ChromaDB is unavailable, the system falls back to PostgreSQL full-text search.

---

## Security Architecture

The CLI includes a complete PKI (Public Key Infrastructure) management system:

1. **Certificate Authority:** `alfred security generate-ca` creates a self-signed root CA using the `rcgen` crate (pure-Rust X.509 certificate generation).
2. **Node Certificates:** `alfred security generate-certs` issues TLS certificates for each cluster node, signed by the CA.
3. **Distribution:** `alfred security distribute-certs` pushes certificates to nodes via SCP.
4. **Docker Secrets:** `alfred security create-secrets` stores credentials as Docker Swarm secrets.
5. **Rotation:** `alfred security rotate-secrets` regenerates and redistributes credentials on a schedule.

SSH operations throughout the system use `StrictHostKeyChecking=accept-new` and per-host timeout enforcement. The `SshManager` serializes operations per host to prevent concurrent session storms on low-powered nodes.

---

## Observability

Every agent publishes `HealthHeartbeat` messages over Zenoh at regular intervals, including hostname, role, uptime in seconds, memory usage in megabytes, and lists of healthy and unhealthy services. The control plane aggregates these into a cluster-wide health view.

Each agent exposes a Prometheus-compatible metrics endpoint on port 9100 with role-specific instrumentation: pipeline latency for the speech role, inference counts and durations for the AI role, detection rates and false positive rates for satellites, and query latencies for the memory role.

The Docker Swarm stack includes Prometheus (metrics collection), Grafana (dashboards), Loki (log aggregation), and Jaeger (distributed tracing) for full observability of the running system.

---

## Project Structure

```
RustAlfred/
├── Cargo.toml                # Workspace root defining all 7 crates
├── Cargo.lock                # Pinned dependency versions
├── CLAUDE.md                 # Project instructions and conventions
├── README.md                 # This document
├── .gitignore                # Excludes target/, .env, credentials
├── config/                   # Runtime TOML configuration files
├── static/                   # Pre-built React frontends served at runtime
│   ├── deploy-manager/       #   Deployment management UI
│   └── wake-word/            #   Wake word training UI
├── crates/                   # The Rust workspace
│   ├── alfred-common/        #   Shared library: topology, SSH, Ollama, Zenoh, config, DB
│   ├── alfred-web/           #   Shared library: Axum SPA, WebSocket, CORS, health, errors
│   ├── alfred-wyoming/       #   Shared library: Wyoming voice protocol implementation
│   ├── alfred-workstation/   #   Binary: deployment orchestrator + wake word trainer (port 8000)
│   ├── alfred-agent/         #   Binary: per-node agent with feature-flagged roles
│   ├── alfred-control/       #   Binary: cluster control plane and event bridge (port 8200)
│   └── alfred-cli/           #   Binary: "alfred" CLI for cluster administration
└── docs/                     # Cluster build and operations documentation
```

---

## Building the System

```bash
# Type-check everything
cargo check --workspace

# Run all tests
cargo test --workspace

# Build the workstation (deployment manager + wake word creator)
cargo build --release -p alfred-workstation

# Build agents for specific node roles
cargo build --release -p alfred-agent --features speech           # alfred-speech node
cargo build --release -p alfred-agent --features satellite        # Pi Zero 2W satellites
cargo build --release -p alfred-agent --features "ai,satellite"   # alfred-ai-functions (AI + satellite)
cargo build --release -p alfred-agent --features db               # alfred-db node
cargo build --release -p alfred-agent --features jetson           # alfred-jetson node
cargo build --release -p alfred-agent --features all              # all roles (for testing)

# Build the control plane
cargo build --release -p alfred-control

# Build the CLI
cargo build --release -p alfred-cli
```

---

## License

Private project — All rights reserved.
