<div align="center">

<img src="docs/assets/logo.svg" width="80" height="80" alt="cadre">

# cadre

**A deterministic runtime for coordinating coding agents**

Turn parallel coding agents from opaque background chat threads into a visible, resumable delivery team—with commit-bound verification and explicit approvals.

<p>
  <a href="README.md">简体中文</a> ·
  <a href="README.en.md"><strong>English</strong></a>
</p>

<p>
  <img src="https://img.shields.io/badge/Rust-stable-3D5A80?style=flat-square" alt="Rust stable" />
  <a href="LICENSE-MIT"><img src="https://img.shields.io/badge/License-MIT%20%7C%20Apache--2.0-3D5A80?style=flat-square" alt="License MIT or Apache-2.0" /></a>
</p>

<p>
  <a href="#what-you-get">What You Get</a> ·
  <a href="#how-it-works">How It Works</a> ·
  <a href="#quick-start">Quick Start</a> ·
  <a href="#core-concepts">Core Concepts</a> ·
  <a href="#status--documentation">Status &amp; Docs</a>
</p>

</div>

---

`cadre` is a single-binary Rust CLI with zero LLM calls. It uses a local append-only SQLite ledger to coordinate coding agents (Claude Code, Codex, Cursor, T3 Code, and others) without replacing your existing tools.

## What You Get

When running multiple coding agents concurrently, two failure modes show up fast: **agents drift and rework** (coordinators dive into low-level debugging, sessions lose context on handoff, work is marked done without clean checks), and **humans lose visibility** (scrolling through long chat threads without knowing real progress, cost, or risk).

`cadre` improves both sides at once:

| Perspective | Concrete Outcome |
|---|---|
| **For Humans (Immediate Visibility)** | Skip chat archaeology. One `cadre status` shows every workstream and next step; one `cadre report` summarizes verified deliverables and spend; `!` surfaces only gated actions waiting on your approval. |
| **For Agents (Reliable Parallel Delivery)** | `chief` is kernel-constrained to decompose and coordinate; `operator` sessions run in isolated Git worktrees, resume cleanly across restarts or model swaps via `brief`, and pass a deterministic receipt gate bound to clean Git commits. |

**What you actually see day to day** (passing work stays quiet; only items needing attention carry `!`):

```text
$ cadre status
cadre  1 goal · 1 active · 1 open · 2 verified · 1 session running
────────────────────────────────────────────────────────────────────────────────

G-1  Refactor single-store operations system                 ━━━─── 2/4 · open
  ✓ C-1  Backend catalog and ledger APIs                         verified · 8m ago
  ✓ C-2  Frontend work-order and intake UI                       verified · 4m ago
  ● C-3  Incremental legacy data import                S-5 · epoch 1 · 16m left
         Next: add idempotent re-import test and run make verify
  ○ C-4  End-to-end independent QA suite                                      open

────────────────────────────────────────────────────────────────────────────────
! E-1 awaiting approval: C-1 requests git.merge (change/12 · sha a1b2c3d · base main) · cadre show E-1
→ cadre show C-3  # inspect progress
```

```text
$ cadre report --since 7d
cadre  report                       2026-12-15T00:00:00Z to 2026-12-22T00:00:00Z
────────────────────────────────────────────────────────────────────────────────
Progress: 2 commitments verified
Spend: 4 sessions; $1.84; 96k input, 12k output tokens
! Action needed: 1 pending approval
```

For a richer visual dashboard or shareable report, pass `--open` (or `--html [file]`) to generate a self-contained single-file HTML view with dark/light theme support, spend bars, and one-click command copy (no server required):

```sh
cadre status --open
cadre report --since 7d --open
```

## How It Works

<p align="center">
  <img src="docs/assets/architecture.en.svg" alt="Cadre architecture: Principal defines goals and approves gated effects; Chief or Steward splits commitments; the deterministic kernel coordinates parallel Operators through the SQLite ledger, handoff briefs, receipt gate, and approval queue" width="100%" />
</p>

1. **External Ledger & Deterministic Briefs**: All progress, decisions, and receipts live in a local hash-chained SQLite ledger. When a session ends or switches models, the next agent runs `cadre brief` to restore goal intent, active decisions, and the latest checkpoint.
2. **Kernel-Executed Receipts & Completion Gate**: Verification commands run through `cadre run`, recording the clean working tree, Git commit SHA, and exit code. `cadre claim` marks a commitment `verified` only when every check is satisfied by a matching receipt.
3. **Role Boundaries & Approval Queue**: `chief` coordinates goals and splits commitments, while the kernel rejects `chief` attempts to join individual commitments or submit completion claims (`steward` may claim unheld commitments under its goal). Plugin-mediated side effects such as `git.merge` wait in the approval queue for `cadre approve` / `reject`.

> **Design Foundations**: Informed by modern management (Mission Command, Grove's Managerial Leverage, One-Way / Two-Way Doors, Separation of Duties, Management by Exception), systems engineering (Blackboard Architecture, checklist gates), and multi-agent case studies. See [Management Inspirations](docs/rationale/management.md) and [Case Reviews](docs/cases/README.md).

## Quick Start

Requires **Rust stable**:

```sh
cargo install --git https://github.com/wty92911/cadre cadre
```

### Mode 1: Attach Existing Agent Sessions (Claude Code / Codex / Cursor / T3 Code)

Run each role in its own terminal or agent session (`cadre join` also prints a `cadre mcp` stdio config snippet for MCP-capable hosts):

```sh
# 1. Principal: initialize ledger and define the goal
cadre init
cadre goal new --project . \
  --title "Refactor single-store operations system" \
  --intent "Complete catalog, intake, work orders, billing, and stocktake with incremental legacy import"
```

```sh
# 2. Coordinator (Chief): split parallel commitments at the goal level
cadre join --seat chief --scope G-1
# Export CADRE_SESSION_TOKEN and CADRE_DB printed above

cadre brief
cadre commit new --goal G-1 --title "Backend catalog and ledger APIs" --check "make verify"
cadre commit new --goal G-1 --title "Frontend work-order and intake UI" --check "make verify"
cadre commit new --goal G-1 --title "Incremental legacy data import" --check "make verify"
```

```sh
# 3. Operator (in an isolated worktree for C-1): implement, verify, and claim
cadre join --seat operator --scope C-1
# Export CADRE_SESSION_TOKEN and CADRE_DB printed above

cadre brief
# ... implement and commit cleanly; run `cadre checkpoint` along the way ...
cadre run -- 'make verify'                  # Records commit-bound receipt R-1
cadre claim --commitment C-1 --receipt R-1  # Deterministic gate -> verified
cadre release --situation "APIs and regression suite passed" --next "Ready for review and merge"
```

```sh
# 4. Principal: check status, reports, and approve gated actions
cadre status
cadre report --since 7d
cadre approve E-1
```

> **About `--check`**: `cadre` does not manage repository-internal test lists or architecture contracts. Expose your evolving checks as one project command (e.g. `make verify`, `cargo test`, or `cantus verify` if using [`cantus`](https://github.com/wty92911/cantus)) and pass it to `--check`.

### Mode 2: Automated Dispatch (`cadre serve`)

With `claude` or `codex` CLI installed locally, `cadre serve` provisions isolated Git worktrees, runs bounded shifts, and preserves dirty worktrees on abnormal exit:

```sh
cadre serve --runner claude-code --max-concurrency 2
```

## Core Concepts

| Concept | Purpose | Commands |
|---|---|---|
| **Goal & Commitment** | Principal defines intent and end state; coordinators split parallel, branch-isolated deliverables with checks | `goal new/list/close` · `commit new` |
| **Ledger & Brief** | SQLite ledger holds durable state; checkpoints save progress and briefs restore context across shifts | `init` · `brief` · `checkpoint` · `release` · `show` |
| **Seat & Dispatch** | Separates coordination (`chief` / `steward`), execution (`operator`), and review (`auditor`) | `join` · `serve` · `message` · `mcp` |
| **Receipt Gate & Approval** | Kernel-executed receipts satisfy completion gates; reversible choices log via `decide`; gated effects wait for `approve` | `run` · `evidence` · `claim` · `decide` · `approve` / `reject` · `status` / `report` |

Use `cadre show C-1` to inspect any object and its event stream, and `cadre describe` for all commands; every command supports `--json`.

## Status & Documentation

- **Implemented**: Hash-chained SQLite ledger (`verify`), deterministic briefs (`brief`), kernel-enforced Chief boundaries, verified receipts (`run`, external read-only `evidence`, JSON numeric assertions, `[fails_on_base]` counter-proofs), `serve` dispatcher with runner allowlists and worktree recovery, first-party GitHub plugin loop, `status` / `show` / `report` / `approve` / `reject` / `mcp`.
- **Roadmap**: Automated cross-family Auditor, Cedar policy engine, OCI container sandboxes, and notification plugins—see [Roadmap](docs/roadmap.md).

<details>
<summary><strong>Workspace Crates</strong></summary>

| Crate | Purpose |
|---|---|
| `cadre-types` | Shared domain types: events, goals, commitments, checkpoints, receipts, neutral plugin protocol |
| `cadre-kernel` | Deterministic kernel: ledger, leases, seat boundaries, completion gate, plugin wiring (zero LLM) |
| `cadre-packet` | Deterministic handoff packet compiler and organization protocol |
| `cadre-runner` | Runners (`claude-code`, `codex`, `script`), worktree sandboxes, allowlists, worktree recovery |
| `cadre-plugin` / `cadre-plugin-github` | Platform-neutral plugin host and first-party GitHub reference plugin |
| `cadre-sim` | Agent failure simulations and chaos drills |
| `cadre` | CLI, `serve` dispatcher, `report` briefings, stdio MCP server |

</details>

- **Design**: [Architecture](docs/design/01-architecture.md) · [Ledger & Continuity](docs/design/02-ledger-and-continuity.md) · [Seats](docs/design/03-seats.md) · [Protocol & Interfaces](docs/design/04-protocol.md) · [Governance](docs/design/05-governance.md) · [Design Language](docs/design/09-design-language.md)
- **Rationale & Cases**: [Management Inspirations](docs/rationale/management.md) · [Agent Pathologies](docs/rationale/agent-pathologies.md) · [ADRs](docs/rationale/decisions.md) · [Case Reviews](docs/cases/README.md) · [Prior Art](docs/rationale/prior-art.md)
- **Plugins & Contributing**: [GitHub Plugin](docs/plugins/github.md) · [GitHub Trial Guide](docs/plugins/github-trial.md) · [Contributing](AGENTS.md)

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
