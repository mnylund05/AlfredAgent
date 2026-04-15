# Alfred — Build Instructions

Build instructions for local development and production deployment across the Alfred cluster.

## Table of Contents

- [Prerequisites](#prerequisites)
- [Workspace Overview](#workspace-overview)
- [Local Development Builds](#local-development-builds)
  - [Type-Checking](#type-checking)
  - [Debug Builds](#debug-builds)
  - [Running Tests](#running-tests)
  - [Linting](#linting)
  - [Frontend Builds](#frontend-builds)
- [Production Builds](#production-builds)
  - [Native Builds (x86_64)](#native-builds-x86_64)
  - [Cross-Compilation (aarch64)](#cross-compilation-aarch64)
  - [Agent Feature Matrix](#agent-feature-matrix)
  - [Full Production Build](#full-production-build)
  - [Frontend Production Builds](#frontend-production-builds)
- [Build Profiles](#build-profiles)
- [Optional Build Features](#optional-build-features)
- [Makefile Reference](#makefile-reference)
- [CI/CD Considerations](#cicd-considerations)
- [Troubleshooting](#troubleshooting)

---

## Prerequisites

### Required

| Tool | Version | Installation |
|------|---------|-------------|
| Rust stable | Latest | `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \| sh` |
| cargo | (comes with Rust) | — |

> **WSL Note**: `$HOME/.cargo/bin` must be on PATH. Add to `~/.bashrc`:
> ```bash
> export PATH="$HOME/.cargo/bin:$PATH"
> ```

### For Frontend Development

| Tool | Version | Installation |
|------|---------|-------------|
| Node.js | 18+ | `nvm install 18` or system package |
| npm | (comes with Node) | — |

### For Cross-Compilation (production)

| Tool | Purpose | Installation |
|------|---------|-------------|
| aarch64-linux-gnu-gcc | Cross-linker for ARM64 | `sudo apt install gcc-aarch64-linux-gnu` |
| Rust aarch64 target | Cross-compile target | `rustup target add aarch64-unknown-linux-gnu` |

### For Optional Features

| Tool | Required For | Installation |
|------|-------------|-------------|
| PyTorch/libtorch | Wake word training (`torch` feature) | See [tch-rs docs](https://github.com/LaurentMazare/tch-rs) |
| ONNX Runtime | AI inference (auto-downloaded) | Bundled via `ort` crate with `download-binaries` |

---

## Workspace Overview

Seven crates — 3 libraries, 4 binaries:

```
crates/
├── alfred-common/       # Lib: cluster topology, SSH, Ollama, Zenoh, config, DB
├── alfred-web/          # Lib: axum SPA, WebSocket, CORS, health, errors
├── alfred-wyoming/      # Lib: Wyoming voice protocol (async I/O)
├── alfred-workstation/  # Bin: deploy manager + wake word (port 8000)
├── alfred-agent/        # Bin: per-node agent (feature-flagged roles)
├── alfred-control/      # Bin: cluster control plane (port 8200)
└── alfred-cli/          # Bin: unified CLI (binary name: alfred)
```

---

## Local Development Builds

Local builds use the `dev` profile (unoptimized, with debug info). Faster compilation, larger binaries.

### Type-Checking

The fastest feedback loop — validates types without producing binaries:

```bash
# Check all crates
cargo check --workspace

# Check a single crate
cargo check -p alfred-workstation
cargo check -p alfred-agent --features speech
cargo check -p alfred-agent --features all

# Via Makefile
make check
```

### Debug Builds

```bash
# Build all binaries (debug mode)
cargo build --workspace

# Build individual binaries
cargo build -p alfred-workstation
cargo build -p alfred-control
cargo build -p alfred-cli

# Build agent with specific roles
cargo build -p alfred-agent --features speech
cargo build -p alfred-agent --features "ai,satellite"
cargo build -p alfred-agent --features satellite
cargo build -p alfred-agent --features db
cargo build -p alfred-agent --features jetson
cargo build -p alfred-agent --features all

# Build workstation with PyTorch training support
cargo build -p alfred-workstation --features torch
```

Output binaries land in `target/debug/`:

```
target/debug/
├── alfred-workstation
├── alfred-agent
├── alfred-control
└── alfred              # CLI binary
```

### Run Without Building Separately

```bash
# Compiles (if needed) and runs immediately
cargo run -p alfred-workstation
cargo run -p alfred-control
cargo run -p alfred-cli -- check health --dry-run
cargo run -p alfred-agent --features speech -- --roles speech
```

### Running Tests

```bash
# All workspace tests (default features)
cargo test --workspace
# Expected: 592 tests across 7 crates

# All tests including agent with all features
cargo test -p alfred-agent --features all
# Expected: 135 additional tests

# Via Makefile
make test          # workspace tests
make test-all      # workspace + agent --features all

# Test a single crate
cargo test -p alfred-web
cargo test -p alfred-common
cargo test -p alfred-workstation
cargo test -p alfred-wyoming

# Run a specific test by name
cargo test -p alfred-workstation test_workstation_config_fields
cargo test -p alfred-web test_unavailable_status

# Show test output
cargo test -p alfred-web -- --nocapture
```

### Linting

```bash
# Clippy with deny-warnings (matches CI)
cargo clippy --all-targets --all-features -- -D warnings

# Via Makefile
make clippy

# Format code
cargo fmt --all
make fmt

# Check formatting without modifying
cargo fmt --all -- --check

# Audit dependencies for vulnerabilities
cargo audit
make audit
```

### Frontend Builds

**Development mode** (with hot reload):

```bash
# Deploy Manager frontend
cd frontend/deploy-manager
npm install
npm run dev            # Vite dev server on :5173

# Wake Word frontend
cd frontend/wake-word
npm install
npm run dev            # Vite dev server on :5174
```

**Build for embedding in Rust binary**:

```bash
cd frontend/deploy-manager
npm install
npm run build          # TypeScript check + Vite build
# Output: frontend/deploy-manager/../backend/static/ (legacy path)

cd frontend/wake-word
npm install
npm run build
```

> **Note**: The Vite build paths (`outDir: '../backend/static'`) are from the legacy Python structure. For the Rust workstation, you may need to copy or symlink the output to `static/deploy-manager/` and `static/wake-word/` respectively.

**Lint frontends:**

```bash
cd frontend/deploy-manager && npm run lint
cd frontend/wake-word && npm run lint
```

---

## Production Builds

Production builds use the `release` profile: optimized for size (`opt-level = "z"`), with LTO, stripped symbols, single codegen unit, and abort-on-panic.

### Native Builds (x86_64)

For running on x86_64 development/build machines:

```bash
# Build all binaries in release mode
cargo build --release -p alfred-workstation
cargo build --release -p alfred-control
cargo build --release -p alfred-cli

# Agent with specific features
cargo build --release -p alfred-agent --features speech
cargo build --release -p alfred-agent --features "ai,satellite"
cargo build --release -p alfred-agent --features satellite
cargo build --release -p alfred-agent --features db
cargo build --release -p alfred-agent --features jetson
cargo build --release -p alfred-agent --features all

# All production binaries at once
make build-all
```

Output: `target/release/`

### Cross-Compilation (aarch64)

All cluster nodes are ARM64 (Raspberry Pi 5, Pi Zero 2W, Jetson Orin Nano). Cross-compile from x86_64:

**1. Install the cross-compilation toolchain:**

```bash
# Debian/Ubuntu
sudo apt install gcc-aarch64-linux-gnu

# Add the Rust target
rustup target add aarch64-unknown-linux-gnu
```

**2. Cross-linker configuration** (already in `.cargo/config.toml`):

```toml
[target.aarch64-unknown-linux-gnu]
linker = "aarch64-linux-gnu-gcc"
```

**3. Build for ARM64:**

```bash
# Single binary
cargo build --release --target aarch64-unknown-linux-gnu -p alfred-control

# Agent with features
cargo build --release --target aarch64-unknown-linux-gnu \
  -p alfred-agent --features speech

# CLI
cargo build --release --target aarch64-unknown-linux-gnu -p alfred-cli
```

Output: `target/aarch64-unknown-linux-gnu/release/`

**4. Build all node binaries:**

```bash
TARGET="--target aarch64-unknown-linux-gnu"

# Management node: control + CLI
cargo build --release $TARGET -p alfred-control
cargo build --release $TARGET -p alfred-cli

# Workstation (may build on mgmt node or separately)
cargo build --release $TARGET -p alfred-workstation

# Per-node agents
cargo build --release $TARGET -p alfred-agent --features speech            # alfred-speech
cargo build --release $TARGET -p alfred-agent --features "ai,satellite"    # alfred-ai-functions
cargo build --release $TARGET -p alfred-agent --features db                # alfred-db
cargo build --release $TARGET -p alfred-agent --features jetson            # alfred-jetson
cargo build --release $TARGET -p alfred-agent --features satellite         # alfred-kitchen, alfred-bedroom
```

### Agent Feature Matrix

Each cluster node gets an agent binary built with specific features:

| Node | Features | Build Command |
|------|----------|--------------|
| alfred-speech | `speech` | `cargo build --release -p alfred-agent --features speech` |
| alfred-ai-functions | `ai,satellite` | `cargo build --release -p alfred-agent --features "ai,satellite"` |
| alfred-db | `db` | `cargo build --release -p alfred-agent --features db` |
| alfred-jetson | `jetson` | `cargo build --release -p alfred-agent --features jetson` |
| alfred-kitchen | `satellite` | `cargo build --release -p alfred-agent --features satellite` |
| alfred-bedroom | `satellite` | `cargo build --release -p alfred-agent --features satellite` |

**Feature dependencies:**

| Feature | Pulls In |
|---------|----------|
| `speech` | `alfred-wyoming` (Wyoming voice protocol) |
| `ai` | `ort` (ONNX Runtime — auto-downloads binaries) |
| `satellite` | `tract-onnx` (lightweight ONNX), `hound` (WAV audio) |
| `db` | (uses sqlx postgres from common) |
| `jetson` | (no additional deps currently) |
| `all` | All of the above |

### Full Production Build

Complete build for all cluster nodes:

```bash
# Using Makefile (native, for local testing)
make build-all

# Cross-compiled for cluster deployment
export CARGO_TARGET=aarch64-unknown-linux-gnu
TARGET="--target $CARGO_TARGET"

cargo build --release $TARGET -p alfred-workstation
cargo build --release $TARGET -p alfred-control
cargo build --release $TARGET -p alfred-cli
cargo build --release $TARGET -p alfred-agent --features speech
cargo build --release $TARGET -p alfred-agent --features "ai,satellite"
cargo build --release $TARGET -p alfred-agent --features db
cargo build --release $TARGET -p alfred-agent --features jetson
cargo build --release $TARGET -p alfred-agent --features satellite
```

### Frontend Production Builds

```bash
# Deploy Manager
cd frontend/deploy-manager
npm ci                   # Clean install (reproducible)
npm run build            # TypeScript check + optimized Vite build

# Wake Word
cd frontend/wake-word
npm ci
npm run build
```

Copy built assets to the expected static directories:

```bash
mkdir -p static/deploy-manager static/wake-word
# Copy built files to static/ directories for SPA serving
```

---

## Build Profiles

Defined in the workspace `Cargo.toml`:

### Dev Profile (default)

```toml
# Cargo defaults — no explicit config needed
# opt-level = 0, debug = true, incremental = true
```

Fast compilation, large binaries, full debug info. Used by `cargo build`, `cargo run`, `cargo test`.

### Release Profile

```toml
[profile.release]
opt-level = "z"       # Optimize for binary size
lto = true            # Link-time optimization (slower build, smaller binary)
strip = true          # Strip debug symbols
codegen-units = 1     # Single codegen unit (better optimization)
panic = "abort"       # No unwinding (smaller binary)
```

Slow compilation, small binaries, no debug info. Used by `cargo build --release`.

**Typical binary sizes (release, aarch64):**

| Binary | Approximate Size |
|--------|-----------------|
| `alfred` (CLI) | ~8-12 MB |
| `alfred-workstation` | ~15-20 MB |
| `alfred-control` | ~10-15 MB |
| `alfred-agent --features speech` | ~12-18 MB |
| `alfred-agent --features satellite` | ~8-12 MB |

---

## Optional Build Features

### Workstation: PyTorch Training

The `torch` feature enables GPU-accelerated wake word model training via libtorch:

```bash
# Requires libtorch installed on system
cargo build -p alfred-workstation --features torch
```

Without this feature, training is not available but all other workstation functionality works.

### ONNX Runtime

The `ort` crate (used by workstation and AI agent) automatically downloads ONNX Runtime binaries at build time via the `download-binaries` feature. No manual installation required.

For custom ONNX Runtime installations:

```bash
export ORT_LIB_LOCATION=/path/to/onnxruntime
cargo build -p alfred-agent --features ai
```

---

## Makefile Reference

```bash
make check          # cargo check --workspace
make test           # cargo test --workspace
make test-all       # workspace tests + agent --features all
make build-all      # Release build all 4 binaries
make clippy         # Lint with clippy (deny warnings)
make audit          # Check deps for vulnerabilities
make fmt            # Format with rustfmt

# Local development (copies .env.local → .env, then runs)
make dev-workstation    # cargo run -p alfred-workstation
make dev-control        # cargo run -p alfred-control
make dev-agent-speech   # cargo run -p alfred-agent --features speech
make dev-agent-ai       # cargo run -p alfred-agent --features "ai,satellite"

# Docker Compose backing services
make dev-services       # docker compose -f docker-compose.local.yml up -d
make dev-stop           # docker compose -f docker-compose.local.yml down
```

---

## CI/CD Considerations

### Minimum CI Pipeline

```bash
# 1. Format check
cargo fmt --all -- --check

# 2. Lint
cargo clippy --all-targets --all-features -- -D warnings

# 3. Tests
cargo test --workspace
cargo test -p alfred-agent --features all

# 4. Build check (ensures everything compiles)
cargo check --workspace
```

### Dependency Auditing

```bash
# Check for known vulnerabilities
cargo audit

# Update dependencies
cargo update
```

### Reproducible Frontend Builds

```bash
cd frontend/deploy-manager && npm ci && npm run build
cd frontend/wake-word && npm ci && npm run build
```

Use `npm ci` (not `npm install`) for reproducible builds from `package-lock.json`.

---

## Troubleshooting

### "linker `aarch64-linux-gnu-gcc` not found"

Install the cross-compilation toolchain:

```bash
sudo apt install gcc-aarch64-linux-gnu
```

### "error: target `aarch64-unknown-linux-gnu` not found"

Add the Rust target:

```bash
rustup target add aarch64-unknown-linux-gnu
```

### Build is very slow

- First build compiles ~200 dependencies. Subsequent builds are incremental.
- Release builds with LTO are significantly slower than debug builds.
- Use `cargo check` for fast type-checking without producing binaries.
- Build only the crate you're working on: `cargo build -p alfred-web`

### "failed to download ONNX Runtime"

The `ort` crate downloads ONNX Runtime at build time. If behind a proxy:

```bash
export HTTPS_PROXY=http://proxy:port
cargo build -p alfred-agent --features ai
```

Or provide a local ONNX Runtime:

```bash
export ORT_LIB_LOCATION=/path/to/onnxruntime
```

### "cannot find -ltorch"

The `torch` feature requires libtorch. Either:
- Install libtorch and set `LIBTORCH=/path/to/libtorch`
- Build without the `torch` feature (training won't be available)

### "cargo not found" (WSL)

Add cargo to PATH:

```bash
export PATH="$HOME/.cargo/bin:$PATH"
# Add to ~/.bashrc for persistence
```

### npm build fails with TypeScript errors

```bash
cd frontend/deploy-manager
rm -rf node_modules
npm ci
npm run build
```
