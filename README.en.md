<div align="center">

<img src="docs/assets/logo.svg" width="80" height="80" alt="cadre">

# cadre

**Git-native multi-agent coordination protocol and live reconciliation**

Help one Lead guide a team of agents toward project goals: clean splits, right-sized dispatch, seamless handoffs, and live visibility.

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
  <a href="#five-commands-three-files">Commands &amp; Files</a> ·
  <a href="#docs--roadmap">Docs</a>
</p>

</div>

---

`cadre` is a single-binary Rust CLI with zero LLM calls and zero SQLite databases. It does not launch agents or duplicate the orchestration built into modern ADEs (T3 Code, Orca, Cursor); instead, it stores **work plans, dispatch briefs, code-tree-bound verification proofs, and handoffs** as plain files inside `.cadre/`, moving with Git across machines and sessions.

## What You Get

When running parallel agents in an ADE, two failure modes recur: **arbitrary task splits collide on hotspot files**, and **humans lose track of who drifted outside scope or modified code after tests ran**.

| Perspective | Direct Outcome |
|---|---|
| **Team Lead (Live Radar)** | One `cadre status` (or `--open` in a browser) inspects `main`, slice branches, and active local worktrees without switching branches—surfacing **out-of-scope edits, sibling overlaps, stale proofs, and unverified merges on `main`**. |
| **Agents (Low Friction, Portable)** | `cadre plan --scan` reveals Git hotspots and co-change clusters before splitting; `cadre brief <slice>` compiles a ready-to-dispatch prompt; each agent runs just **one extra command** (`cadre done <slice>`); any new session or cloud agent resumes directly from Git. |

**What `cadre status` shows you** (quiet by default; drift and risk surface at the top with `!`):

```text
$ cadre status
purchase-history  Purchase history lookup  3 slices · 1 integrated · 1 ready · 1 active
────────────────────────────────────────────────────────────────────────────────────────
! search-ui  modified out-of-scope file: src/server.rs (overlaps with import)
  → revert the edit or adjust writes in plan.md
! main  slices merged without a full main verification
  → run `cadre done --main --work purchase-history`

✓ import      Historical import & idempotency                                integrated
◐ price-hint  Same-plate price hints               ready · local check · not reviewed
● search-ui   Purchase filter UI                     active · 18m ago · needs import

→ cadre brief price-hint --work purchase-history  # compile dispatch brief
```

Pass `--open` (or `--html [file|-]`) for a self-contained single-file HTML view with an inline slice dependency & boundary graph:

```sh
cadre status --open
```

## How It Works

<p align="center">
  <img src="docs/assets/architecture.en.svg" alt="Cadre Git-native architecture: Team Lead writes .cadre/work/plan.md, cadre brief compiles briefs for parallel ADE agents, agents run cadre done for code-tree-hashed proof, and cadre status reconciles planned boundaries against live branches and worktrees" width="100%" />
</p>

1. **Split by Real Conflict Surface, Not Role-Play**: `cadre plan --scan` mines recent Git hotspots and co-change pairs (plus `cantus.toml` modules if present). Every slice declares **what paths it writes (`writes`), its primary failure risk (`risk`), how to verify (`verify`), and dependencies (`needs`)**; `cadre plan --check` statically rejects parallel path overlaps and dependency cycles.
2. **No Status Fields in `.cadre/`, Zero Parallel Merge Conflicts**: One file, one writer—the Lead edits `plan.md`, and each agent creates only `slices/<slice>.md` and `slices/<slice>.evidence.json` on its own branch. Slice states (`not_started`, `active`, `ready`, `needs_reverify`, `integrated`) are derived live from Git and worktrees, eliminating stale trackers and merge conflicts.
3. **Proofs Bound to Code-Tree Hash (Excluding `.cadre/`)**: `cadre done` runs `verify` on a clean business working tree and hashes the Git tree without `.cadre/`. Updating handoff notes never invalidates proof; changing a single byte of code immediately marks the slice `needs_reverify`; edits to test or verification paths (`verify_paths`) are flagged explicitly.

> **Clear Toolchain Boundaries**: Your ADE (T3 Code, Orca, Cursor) handles agent execution and worktrees; your repository (`Makefile`, `justfile`, or [`cantus`](https://github.com/wty92911/cantus)) owns long-lived contracts and test suites; `cadre` owns **per-goal slice boundaries, portable handoffs, and plan-vs-reality reconciliation**. See [Management Inspirations](docs/rationale/management.md) and [Case Reviews](docs/cases/README.md).

## Quick Start

Requires **Rust stable**:

```sh
cargo install --git https://github.com/wty92911/cadre cadre
```

### Right-Sized Ceremony

- **Single-agent quick fix**: skip `cadre` altogether.
- **Parallel slices (hours) or multi-day / cross-machine work**:

```sh
# 1. Lead: scan hotspots, initialize plan, edit slices, validate boundaries
cadre plan --scan
cadre plan --init purchase-history --title "Purchase history lookup" --verify "make verify"
cadre plan --check purchase-history
git add .cadre && git commit -m "cadre: add purchase-history plan"

# 2. Lead: compile briefs and dispatch to parallel subagents in T3 Code / Orca
cadre brief import --work purchase-history
cadre brief search-ui --work purchase-history

# 3. Subagent (on its isolated worktree / branch cadre/purchase-history/<slice>):
#    after committing business code, run one command
cadre done import --summary "Idempotent import with duplicate regression tests"
git add .cadre && git commit -m "cadre: finish import"

# 4. Lead: track drift live, verify main after merging, then archive
cadre status --open
cadre done --main --work purchase-history
cadre close purchase-history
```

## Five Commands, Three Files

| Command | Actor | Purpose |
|---|---|---|
| `cadre plan --scan / --init / --check` | Lead | Scan hotspots & co-changes, scaffold `plan.md`, validate overlaps/cycles/hotspots |
| `cadre brief <slice> [--review]` | Lead → Agent / Reviewer | Compile execution brief (writes, no-touch zone, tier) or read-only cross-family review brief |
| `cadre done <slice> [--main / --review]` | Agent / Lead | Run checks for code-tree-hashed proof or record independent review (preserving handoff notes) |
| `cadre status [--open / --repos]` | Lead / Principal | Reconcile plan against live branches/worktrees; list dispatchable slices, drift, and escalations |
| `cadre close <slug>` | Lead | Collapse an integrated plan into `.cadre/archive/<slug>.md` and remove `.cadre/work/<slug>/` |

Only three file types live in `.cadre/`: `config.toml`, `work/<slug>/plan.md` (slices carry `tier` and `review`), and `work/<slug>/slices/<slice>.{md,evidence.json}`. See the one-page Lead protocol in [skills/cadre-lead/SKILL.md](skills/cadre-lead/SKILL.md). Every command supports `--json`.

## Docs & Roadmap

*(Design and rationale docs are maintained in Simplified Chinese.)*

- **Design & ADRs**: [Architecture](docs/design/01-architecture.md) · [Roadmap](docs/roadmap.md) · [ADRs (ADR-017)](docs/rationale/decisions.md) · [Design Language](docs/design/09-design-language.md)
- **Foundations & Reviews**: [Management Inspirations](docs/rationale/management.md) · [Agent Pathologies](docs/rationale/agent-pathologies.md) · [Case Reviews](docs/cases/README.md) · [Prior Art](docs/rationale/prior-art.md)
- **Archive & Contributing**: The previous SQLite ledger + dispatcher codebase is preserved at Git tag `archive/v0-ledger`. See [AGENTS.md](AGENTS.md).

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
