# Sol-Sandbox

A Solana Playground–style backend that accepts source files, queues builds in Redis Streams, runs `anchor build` inside a Docker sandbox, streams logs, extracts Anchor IDLs, and exposes API endpoints for job creation and polling.

## Architecture

```
┌─────────────┐         ┌───────────┐         ┌──────────────────┐
│   Client    │ ──────> │  API      │ ──────> │  Redis Streams   │
│  (curl/UI)  │ <────── │ (axum)    │ <────── │  + Job Hashes    │
└─────────────┘         └───────────┘         └────────┬─────────┘
                                                       │
                                              ┌────────▼─────────┐
                                              │     Worker       │
                                              │  (consumer grp)  │
                                              └────────┬─────────┘
                                                       │
                                              ┌────────▼─────────┐
                                              │  Docker sandbox  │
                                              │  (anchor build)  │
                                              └──────────────────┘
```

## Project Structure

```
sol-sandbox/
├── app/
│   ├── api/                    # HTTP API service (axum)
│   └── sandbox-workers/        # Worker service (Redis consumer)
├── crates/
│   └── sol-sandbox-core/       # Shared library
│       ├── config.rs           # Environment configuration
│       ├── docker_runner.rs    # Docker execution + timeout
│       ├── models.rs           # Request/response types
│       ├── queue.rs            # Redis Streams operations
│       ├── redis_keys.rs       # Key naming conventions
│       ├── storage.rs          # Workspace + IDL discovery
│       └── validation.rs       # Path/content validation
├── docker-compose.yml          # Redis for local dev
├── .env.example                # Configuration template
└── Cargo.toml                  # Workspace definition
```

## Prerequisites

- Rust 1.75+ (2021 edition)
- Docker with daemon running
- Redis (via docker-compose or external)

## Quick Start

### 1. Start Redis

```bash
docker-compose up -d
```

### 2. Configure Environment

```bash
cp .env.example .env
# Edit .env as needed (defaults work for local dev)
```

### 3. Build the Builder Image

The backend expects a Docker image with Solana + Anchor + Rust toolchain. Create one:

```dockerfile
# Dockerfile.builder
FROM rust:1.75-bookworm

# Install Solana CLI
RUN sh -c "$(curl -sSfL https://release.anza.xyz/v3.1.8/install)"
ENV PATH="/root/.local/share/solana/install/active_release/bin:$PATH"

# Install Anchor
RUN cargo install --git https://github.com/coral-xyz/anchor avm --locked
RUN avm install 0.32.1
RUN avm use 0.32.1

WORKDIR /work
```

Build it:

```bash
docker build -f Dockerfile.builder -t solana-anchor-builder:latest .
```

Or use a pre-built image and set `BUILDER_IMAGE` in `.env`.

### 4. Run the Services

In separate terminals:

```bash
# Terminal 1: API server
cargo run -p sol-sandbox-api

# Terminal 2: Worker
cargo run -p sol-sandbox-workers
```

## API Reference

### POST /build

Submit a build job.

**Request:**

```json
{
  "files": [
    ["/src/lib.rs", "use anchor_lang::prelude::*;\n\ndeclare_id!(\"Fg6PaFpoGXkYsidMpWTK6W2BeZ7FEfcYkg476zPFsLnS\");\n\n#[program]\npub mod my_program {\n    use super::*;\n\n    pub fn initialize(ctx: Context<Initialize>) -> Result<()> {\n        Ok(())\n    }\n}\n\n#[derive(Accounts)]\npub struct Initialize {}"]
  ],
  "uuid": null,
  "flags": {
    "noDocs": true,
    "safetyChecks": false,
    "seedsFeature": false
  }
}
```

**Response:**

```json
{
  "uuid": "550e8400-e29b-41d4-a716-446655440000"
}
```

**Idempotency:** If you provide a `uuid`, the job won't be enqueued twice.

### GET /build/:uuid

Get job status and logs.

**Response (queued):**

```json
{
  "uuid": "550e8400-e29b-41d4-a716-446655440000",
  "state": "queued",
  "progress": 0,
  "logs": ["[2024-01-15T10:00:00Z] Job queued"],
  "created_at": "2024-01-15T10:00:00Z"
}
```

**Response (completed):**

```json
{
  "uuid": "550e8400-e29b-41d4-a716-446655440000",
  "state": "completed",
  "progress": 100,
  "logs": ["...", "[worker] Job completed successfully"],
  "result": {
    "stderr": "",
    "idl": { "version": "0.1.0", "name": "my_program", ... },
    "artifacts": ["target/deploy/my_program.so", "target/deploy/my_program-keypair.json"]
  },
  "created_at": "2024-01-15T10:00:00Z",
  "started_at": "2024-01-15T10:00:01Z",
  "finished_at": "2024-01-15T10:01:30Z"
}
```

### GET /health

Health check endpoint.

```json
{ "status": "ok" }
```

## Example curl Commands

### Submit a Build Job

```bash
curl -X POST http://localhost:3000/build \
  -H "Content-Type: application/json" \
  -d '{
    "files": [
      ["/src/lib.rs", "use anchor_lang::prelude::*;\n\ndeclare_id!(\"Fg6PaFpoGXkYsidMpWTK6W2BeZ7FEfcYkg476zPFsLnS\");\n\n#[program]\npub mod my_program {\n    use super::*;\n\n    pub fn initialize(ctx: Context<Initialize>) -> Result<()> {\n        Ok(())\n    }\n}\n\n#[derive(Accounts)]\npub struct Initialize {}"]
    ],
    "flags": {"noDocs": true}
  }'
```

### Poll Job Status

```bash
curl http://localhost:3000/build/550e8400-e29b-41d4-a716-446655440000
```

### Poll with jq for Pretty Output

```bash
watch -n 2 'curl -s http://localhost:3000/build/YOUR-UUID | jq'
```

## Configuration

| Variable | Default | Description |
|----------|---------|-------------|
| `REDIS_URL` | `redis://127.0.0.1:6379` | Redis connection URL |
| `PORT` | `3000` | API server port |
| `BUILDER_IMAGE` | `solana-anchor-builder:latest` | Docker image for builds |
| `JOB_TTL_SECS` | `3600` | Job data TTL in Redis (1 hour) |
| `BUILD_TIMEOUT_SECS` | `120` | Max build time before kill |
| `SCAFFOLD_ANCHOR_WORKSPACE` | `true` | Auto-scaffold Anchor.toml for SolPG-style projects |
| `MAX_FILE_SIZE` | `10485760` | Max file size in bytes (10MB) |
| `MAX_FILES` | `100` | Max files per request |

## Redis Data Model

- **Stream:** `sol-sandbox:build_jobs` (consumer group: `sol-sandbox`)
- **Job Hash:** `sol-sandbox:job:<uuid>` (state, progress, timestamps, result)
- **Job Logs:** `sol-sandbox:job:<uuid>:logs` (list, trimmed to ~2000 lines)

All keys have TTL matching `JOB_TTL_SECS`.

## Security Notes

The Docker sandbox runs with:
- `--network=none` (no network access)
- `--cpus=2` (CPU limit)
- `--memory=4g` (memory limit)
- `--pids-limit=256` (process limit)

**This is MVP-level sandboxing.** See hardening TODOs below.

## Production Hardening TODOs

- [ ] **Stronger Isolation:** Replace Docker with gVisor/Firecracker/microVMs
- [ ] **Artifact Storage:** Upload `.so` files and IDL to S3/GCS
- [ ] **Retry/DLQ:** Implement retry logic with dead-letter queue for failed jobs
- [ ] **Auth/Rate Limiting:** Add API authentication and per-user rate limits
- [ ] **Seccomp Profiles:** Apply seccomp filters to Docker containers
- [ ] **Observability:** Add Prometheus metrics, distributed tracing
- [ ] **Horizontal Scaling:** Deploy multiple worker replicas
- [ ] **Input Sanitization:** Additional validation on source code content
- [ ] **Resource Quotas:** Per-user build limits and quotas

## Development

### Run Tests

```bash
cargo test --workspace
```

### Check Lints

```bash
cargo clippy --workspace
```

### Format Code

```bash
cargo fmt --all
```

## License

MIT
