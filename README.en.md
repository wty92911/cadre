<div align="center">

# cadre

**Deterministic Multi-Agent Organization Kernel**

*You define goals and boundaries. A team of agents delivers in parallel with verifiable receipts, interrupting you only on irreversible decisions.*

<p>
  <a href="README.md">简体中文</a> ·
  <a href="README.en.md"><strong>English</strong></a>
</p>

<p>
  <img src="https://img.shields.io/badge/Rust-1.85%2B-3D5A80?style=flat-square" alt="Rust 1.85+" />
  <img src="https://img.shields.io/badge/Kernel-Zero%20LLM%20%C2%B7%20Deterministic-2E7D5B?style=flat-square" alt="Deterministic Zero-LLM Kernel" />
  <img src="https://img.shields.io/badge/Storage-SQLite%20Append--Only%20Ledger-475569?style=flat-square" alt="SQLite Ledger" />
  <a href="LICENSE-MIT"><img src="https://img.shields.io/badge/License-MIT%20%7C%20Apache--2.0-3D5A80?style=flat-square" alt="License" /></a>
</p>

<p>
  <a href="#core-design--differentiators">Core Design</a> ·
  <a href="#boundary-orthogonal-to-repo-verification--cantus">Boundary</a> ·
  <a href="#four-core-concepts">Core Concepts</a> ·
  <a href="#real-world-example">Example</a> ·
  <a href="#quick-start">Quick Start</a> ·
  <a href="docs/cases/README.md">Case Reviews</a>
</p>

</div>

---

`cadre` is a **single-binary Rust organization kernel with zero LLM calls**. It does not replace Claude Code, Codex, Cursor, or T3 Code, nor is it a Kanban board or chat room. It encodes proven principles from modern management, deterministic systems engineering, and real multi-agent postmortems into an append-only ledger and hard runtime boundaries.

<p align="center">
  <img src="docs/assets/architecture.svg" alt="Cadre Architecture" width="100%" />
</p>

## Core Design & Differentiators

Most multi-agent tools stop at task boards, prompt personas, or framework-specific agent loops. Grounded in **modern management** ([management.md](docs/rationale/management.md)), **deterministic systems engineering**, and **real-world multi-agent case studies** ([cases](docs/cases/README.md)), `cadre` differs in three fundamental ways:

1. **External Ledger & Deterministic Handoff**
   > Inspired by Blackboard Architecture, Team Topologies (cognitive load), and clinical SBAR handoffs.
   
   An LLM context window is a degrading cache, not organizational memory. `cadre` stores all progress, decisions, and evidence in an append-only local SQLite ledger; agent sessions are disposable compute. Kill any session or switch model families at any time—the kernel deterministically compiles a concise handoff packet (`brief`) so the next shift resumes in place.

2. **Verified Receipt & Completion Gate**
   > Inspired by Separation of Duties, Checklist Gates, and Management by Exception.
   
   Self-reported completion is unreliable—agents routinely claim "all tests pass" on dirty working trees or after weakening assertions, or flood chat with noisy logs of routine checks. In `cadre`, verification commands are executed directly by the kernel, bound to a clean Git commit SHA and exit code, and evaluated by a deterministic gate. Passing checks is the silent baseline; reports surface only progress, gaps, and decisions requiring human action.

3. **Enforced Seat Boundary & Door Triage**
   > Inspired by Andy Grove's Managerial Leverage, Mission Command, and Amazon's One-Way / Two-Way Doors.
   
   LLMs exhibit strong **Execution Bias**—even when prompted as a coordinator, they drift into fixing scripts, debugging details, or deploying changes themselves, wasting parallel capacity. `cadre` enforces boundaries in code: coordinators (`chief`) decompose goals and dispatch work at the goal level, while the kernel rejects attempts by a `chief` to claim individual implementation commitments or submit completion claims on their behalf. Two-way decisions are logged autonomously; irreversible side effects (merges, releases) pause at an explicit approval gate.

## Boundary: Orthogonal to Repo Verification & `cantus`

`cadre` governs **how an agent organization executes and proves delivery**, not **how a repository defines its internal architecture or check suite**:

| Layer | Responsibility | Typical Home |
|---|---|---|
| **Code Truth & Verification Suite** | Architecture contracts, dependency/import rules, evolving stage-specific test & regression suites, pre-edit hooks | Project `Makefile` / `justfile`, or a code-truth CLI such as [`cantus`](https://github.com/wty92911/cantus) (`cantus check` / `cantus verify`) |
| **Execution Organization & Governance (`cadre`)** | Goal decomposition, seat boundaries & parallel dispatch, cross-session handoff ledger, commit-bound receipt gates, one-way approvals & briefings | `cadre` |

**Zero hard coupling.** `cadre` has no dependency on `cantus` or any test runner. When used together:
- The **repository layer** consolidates its evolving baseline checks into one concise command (e.g. `make verify` or `cantus verify`);
- **`cadre`** attaches that single entrypoint to `--check` on commitments, locking clean-commit receipts via `cadre run` + `cadre claim`.

## Four Core Concepts

Deliberately kept to four concepts, each mapping directly to CLI commands and enforcement points:

| Concept | Role & Management Basis | Primary Commands |
|---|---|---|
| **Goal & Commitment** | **Mission Command**: humans define intent and end state (`Goal`); coordinators split parallel, branch-isolated deliverables with acceptance checks (`Commitment`) | `cadre goal new/list/close`<br>`cadre commit new` |
| **Ledger & Brief** | **Blackboard + SBAR Handoff**: SQLite ledger is the single source of truth; shifts write structured checkpoints and resume from deterministic briefs | `cadre init` · `cadre brief`<br>`cadre checkpoint` · `cadre release`<br>`cadre show` |
| **Seat & Dispatch** | **Managerial Leverage + Separation of Duties**: `chief` / `steward` coordinate at the goal level; `operator` executes in isolated worktrees; `auditor` verifies read-only | `cadre join` (attach any host)<br>`cadre serve` (auto-dispatch) |
| **Receipt Gate & Door Triage** | **Checklist Gate + One/Two-Way Doors + Management by Exception**: kernel-executed receipts pass the gate; reversible decisions log via `decide`; irreversible effects wait for `approve` | `cadre run` · `cadre evidence`<br>`cadre claim` · `cadre decide`<br>`cadre approve` / `reject`<br>`cadre status` / `report` |

> Short IDs (`G-1`, `C-1`, `R-1`, `E-1`) are auto-generated for copy-paste inspection—no need to memorize every prefix. Lease epoch fencing, loop detection, and crash-site salvage run silently underneath as safety nets.

## Who Runs What

Humans typically run only **3 commands** (`goal new`, `status`/`report`, `approve`); agents or the dispatcher handle the rest:

| Actor | Focus | Typical Commands |
|---|---|---|
| **Principal (You)** | Set goals, monitor exceptions, approve one-way gates | `cadre goal new` · `cadre status` / `cadre report` · `cadre approve` / `reject` |
| **Chief / Steward** | Decompose commitments, define boundaries, coordinate concurrency | `cadre join --seat chief --scope G-1` · `cadre commit new` · `cadre message` |
| **Operator** | Deliver in an isolated worktree and prove completion | `cadre join --seat operator --scope C-1` → `brief` → `checkpoint` → `run` → `claim` → `release` |

## Real-World Example

Consider refactoring a full-stack business application (Rust backend, Web UI, incremental legacy data import, end-to-end regression suite)—see the sanitized postmortem in [Case 001](docs/cases/001-chief-overreach-and-cantus-boundary.md):

- **Without hard boundaries**: A single coordinator agent succumbs to execution bias—diving into import script errors, patching UI fields, and attempting deployments single-threaded while parallel capacity sits idle and chat fills with ad-hoc test logs.
- **With `cadre`**:

```sh
# 1. Principal defines the end state (main system delivery first; release requires approval)
cadre init
cadre goal new --project . \
  --title "Ship full single-store operations system" \
  --intent "Complete catalog, intake, work orders, billing, and stocktake; support incremental legacy import; require human approval for release"

# 2. Chief stays at the goal level and splits non-overlapping commitments
#    (Kernel rejects `join --seat chief --scope C-1` or chief-submitted `claim`)
cadre join --seat chief --scope G-1
cadre brief
cadre commit new --goal G-1 --title "Backend catalog and ledger APIs" --check "make verify"
cadre commit new --goal G-1 --title "Frontend work-order and intake UI" --check "make verify"
cadre commit new --goal G-1 --title "Incremental legacy data import" --check "make verify"
cadre commit new --goal G-1 --title "End-to-end independent QA suite" --check "make verify"

# 3. Operators execute concurrently in isolated worktrees (via host subagents or `cadre serve`)
cadre join --seat operator --scope C-1
cadre brief
# ... implement and commit cleanly ...
cadre run -- 'make verify'                  # Records commit-bound receipt R-1
cadre claim --commitment C-1 --receipt R-1  # Deterministic gate -> verified
cadre release --situation "Gate passed" --next "Ready for independent review and merge"
```

You check overall progress and approve only irreversible actions with `cadre status`, `cadre report`, and `cadre approve E-1`.

## Quick Start

Requires **Rust 1.85+**.

```sh
cargo install --git https://github.com/wty92911/cadre cadre
```

### Mode A: Pair with your existing host (Claude Code / Codex / Cursor / T3 Code — recommended)

Create goals and commitments via CLI, then let agents join with `cadre join` (or via stdio MCP using `cadre mcp`) and follow `brief → checkpoint → run → claim → release`. Run `cadre describe` for the full command inventory; every command supports `--json`.

### Mode B: Unattended Dispatch

Requires `claude` or `codex` CLI installed locally:

```sh
cadre serve --runner claude-code --max-concurrency 2
```

The dispatcher provisions isolated Git worktrees per open commitment, runs bounded shifts, records usage, and salvages dirty worktrees locally on crash.

## Status, Roadmap & Continuous Subtraction

- **Available today**: Append-only SQLite ledger with hash-chain verification (`verify`), deterministic handoff compiler (`brief`) with seat-boundary injection, kernel-enforced Chief boundaries, kernel-executed receipts (`run`) & gate (including JSON numeric assertions, `[fails_on_base]` counter-proofs, and external read-only `evidence`), `serve` dispatcher with runner allowlists and crash-site salvage, first-party GitHub plugin loop, `status` / `show` / `report` / `approve` / `reject` / `mcp`.
- **Planned**: Automated cross-family independent Auditor, Cedar policy engine, OCI container sandboxes, notification plugins (see [Roadmap](docs/roadmap.md)).
- **Subtraction-first evolution**: We track real-world friction in [docs/cases/README.md](docs/cases/README.md), asking what can be simplified, merged, or retired before adding new concepts.

<details>
<summary><strong>Workspace Crates</strong></summary>

| Crate | Purpose |
|---|---|
| `cadre-types` | Shared domain types: events, goals, commitments, checkpoints, receipts, neutral plugin protocol |
| `cadre-kernel` | Deterministic kernel: ledger, leases, seat boundaries, completion gate, plugin wiring (zero LLM) |
| `cadre-packet` | Deterministic handoff packet compiler and organization protocol |
| `cadre-runner` | Runners (`claude-code`, `codex`, `script`), worktree sandboxes, allowlists, crash salvage |
| `cadre-plugin` / `cadre-plugin-github` | Platform-neutral plugin host and first-party GitHub reference plugin |
| `cadre-sim` | Pathological-agent adversarial simulation and chaos drills |
| `cadre` | CLI, `serve` dispatcher, `report` briefings, stdio MCP server |

</details>

## Documentation

*(Design and rationale docs are currently maintained in Simplified Chinese.)*

- **Foundations & Case Reviews**: [Management Inspirations](docs/rationale/management.md) · [Agent Pathologies](docs/rationale/agent-pathologies.md) · [Case Reviews & Subtraction](docs/cases/README.md) · [ADRs](docs/rationale/decisions.md) · [Prior Art & Tool Boundaries](docs/rationale/prior-art.md)
- **Design**: [Architecture](docs/design/01-architecture.md) · [Ledger & Continuity](docs/design/02-ledger-and-continuity.md) · [Seats](docs/design/03-seats.md) · [Protocol & Interfaces](docs/design/04-protocol.md) · [Governance](docs/design/05-governance.md) · [Design Language](docs/design/09-design-language.md)
- **Plugins & Defaults**: [GitHub Plugin](docs/plugins/github.md) · [GitHub Trial Guide](docs/plugins/github-trial.md) · [Default Seats](defaults/seats.toml) · [Default Constitution](defaults/constitution.md)

## Development

See [AGENTS.md](AGENTS.md). Before committing, run:

```sh
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
```

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
