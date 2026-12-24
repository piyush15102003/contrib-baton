# High-Level Design: contrib-baton

**Author:** piyush15102003
**Date:** 2026-12-23
**Status:** Draft
**Inputs:** [PRD](../PRD.md) · [PROBLEMS.md](../../PROBLEMS.md)

## 1. Context

Open-source contributors with PRs and issues across many repos lose work to timing and to rules they can't see. Claims go to faster people, PRs sit in first-contributor CI approval for days, and projects that ban AI-assisted work delete contributions. Existing tools cover parts of this (issue lists, per-repo merge-likelihood checks, issue-availability scoring; see PRD § Prior art). None tracks whose turn it is across a contributor's open PRs or classifies AI policies into enforceable levels. No code exists yet. This is a new Rust project.

## 2. Goals & Non-Goals

### Goals
- Every open PR where the user owes a response appears in the report, with days waiting. 0 YOUR_TURN items older than 72h left unreported.
- Recommended issues: median age at first sight < 24h; ≥ 30% still unclaimed 48h later.
- 100% of recommended repos carry an AI-policy level. 0 BAN repos in the default list.
- Full report in < 60s for ≤ 30 watched repos, using < 100 GraphQL points per run (budget: 5,000/hour).
- Runs with only a GitHub token: no LLM, no server, no account.

### Non-Goals
- **Write actions on GitHub** (comment, claim, assign, PR, push). The tool's trust depends on being read-only, and automated posting is what maintainers are banning.
- **AI-generated code or comments in the core.** Keeps the tool usable and credible in repos that ban AI.
- **Hosted service, accounts, telemetry.** The token stays on the user's machine, and the tool costs nothing to run.
- **GitLab, Gerrit, mailing-list patches.** Out of scope for v1. The data model keys items by `forge` so adapters can be added later.
- **Social-media or news scraping.** It's noisy and breaks often. "Stack news" means GitHub releases only (P1).

## 3. Design Overview

contrib-baton is a single Rust binary that one user runs, about once a day, locally or in a GitHub Action. A run does seven steps:
1. Loads config and a GitHub token.
2. Opens a local SQLite cache.
3. Fetches the user's open PRs, candidate issues and repo policy files through typed GitHub GraphQL queries.
4. Classifies each PR's turn state.
5. Classifies each repo's AI policy from `rules.toml`.
6. Scores candidate issues with a formula whose inputs are all shown.
7. Renders one self-contained HTML file with askama.

If a fetch stage fails or hits the rate limit, the other sections still render, the failed section is marked incomplete, and the process exits with code 1.

## 4. Detailed Design

### Architecture

```mermaid
graph TD
    User[User / GitHub Action] -->|CLI args, config.toml| CLI[contrib-baton CLI]
    CLI -->|RunConfig| Core[contrib-baton-core]
    Core -->|GraphQL over HTTPS, async| GH[(GitHub GraphQL API)]
    Core -->|SQL| DB[(SQLite cache file)]
    Rules[rules.toml, bundled + local override] -->|parsed at start| Core
    Core -->|Report model| CLI
    CLI -->|askama render| HTML[report.html]
```

### Components

**`contrib-baton` (binary crate).** A thin shell with no business logic. It:
- parses args (clap) and loads `config.toml`
- resolves the token: `GITHUB_TOKEN`, else the output of `gh auth token`, else exit 2 with instructions
- calls the core
- renders askama templates to `report.html`
- maps the outcome to exit codes: 0 complete, 1 partial, 2 config or token error

Commands:
- `run` (default): produces the report.
- `doctor`: checks the token, its scopes, the rate limit, and that the DB opens.

**`contrib-baton-core` (library crate).** All logic, in seven modules. Each module is testable without the network.

| Module | Responsibility | Requirement |
|---|---|---|
| `github` | Typed GraphQL queries (`graphql_client`, schema pinned in `schema/github.graphql`). Every query also requests `rateLimit { cost remaining resetAt }`. A budget guard skips a stage when remaining points are below its estimated cost. | R1–R6 |
| `store` | SQLite through rusqlite (bundled). Schema version in `PRAGMA user_version`. A **disposable cache**: if the file is corrupt or the version is unknown, rename it to `.bak`, create a fresh file, and log a warning. A run is never blocked. | R2, R4, R5 |
| `turns` | PR state machine. Input: reviews, unresolved review threads, head-commit check suites, mergeable state, last comment author. Output: `YourTurn(reason)`, `TheirTurn(reason)` or `Unknown`, plus time in that state. Pure function. | R1, R2 |
| `policy` | Classifies a repo's contribution files as `Ban`, `Restrict(rules)`, `Disclose(text)`, `Permit` or `Unknown`. The output quotes the matching line and gives the file URL. Driven by `rules.toml`. Results are cached per repo and keyed by file blob OID, so an unchanged file is never re-classified. The cache is refreshed after at most 7 days. | R5 |
| `stack` | Language and area weights from the user's merged PRs (weight 3) and owned non-fork repos (weight 1). Overridden by `[stack]` in config. | R6 |
| `issues` | Collects candidates from (a) repos the user has merged PRs in and (b) language search for `good first issue` / `help wanted`. Excludes issues that have an assignee, a linked open PR (cross-reference or connected events), or a claim comment less than 30 days old. Claim phrases live in `rules.toml`. | R3 |
| `score` | `score = w1·task_fit + w2·maintainer_activity + w3·review_speed + w4·outside_merge_rate + w5·freshness` (v0.3.1; terms and research sources in `docs/lld/issue-finder.md` §10). Each term is normalised to 0–1, the weights come from config, and every term is stored next to the total for display. | R4 |

**`rules.toml`.** A data file, so people can fix policy and claim detection without knowing Rust.
- **Contents:** `[[policy]]` entries (phrase regex, level, priority) and `[[claim]]` phrases.
- **Shipping:** bundled at compile time with `include_str!`. A local `rules.toml` in the platform config dir (see LLD turn-tracker §6.3) merges over it.
- **Validation:** checked at load. An invalid regex exits 2 and names the line.

### Data Flow

One `contrib-baton run`:

```mermaid
sequenceDiagram
    participant U as User
    participant C as CLI
    participant K as core
    participant S as SQLite
    participant G as GitHub GraphQL
    U->>C: contrib-baton run
    C->>C: load config, rules.toml, token
    C->>K: run(RunConfig)
    K->>S: open (migrate, or move to .bak and recreate)
    K->>G: search open PRs by login + reviews + threads + check suites (paged, 50/page)
    G-->>K: PR data + rateLimit
    K->>K: turns::classify for each PR
    K->>S: read/write latency_samples, seen_items
    K->>G: merged PRs (stack) + issue search per top language
    G-->>K: candidate issues
    K->>S: repo_policy lookup by blob OID
    K->>G: CONTRIBUTING / PR template / AI policy blobs, only on cache miss (aliased, 20 repos/query)
    G-->>K: file contents
    K->>K: policy::classify, issues::filter, score::rank
    K->>S: insert runs row (status, cost, partial sections)
    K-->>C: Report { sections, incomplete[] }
    C->>U: write report.html, exit 0 or 1
```

**Rate-limit budget (estimate, to verify in Phase 1):**
- PRs: ~28 per search page, whatever the result count (GitHub charges by requested limits; see the turn-tracker LLD §6.2)
- searches: about 5
- policy blobs: about 2
- issue details: about 8

Total: roughly 45 points per run. The goal ceiling is 100.

### Data Model

```mermaid
erDiagram
    runs {
        integer id PK
        text started_at
        text finished_at
        text status "complete|partial|failed"
        integer graphql_cost
        text incomplete_sections "JSON array"
    }
    repo_policy {
        text repo PK "owner/name"
        text level "ban|restrict|disclose|permit|unknown"
        text quote
        text source_url
        text blob_oid
        text fetched_at
    }
    latency_samples {
        text repo
        integer pr_number
        text kind "first_review|ci_approval"
        real hours
        text observed_at
    }
    seen_items {
        text item_key PK "forge:owner/name#num"
        text kind "pr|issue"
        integer first_seen_run FK
        text last_state
    }
    runs ||--o{ seen_items : "first saw"
```

Everything in the DB can be fetched again. That's why losing the file (the disposable-cache rule) only costs "new since last run" and the latency history.

### Technology Choices

| Technology | Purpose | Why this over alternatives |
|---|---|---|
| Rust (2024 edition), cargo workspace | Language and layout | Single static binary, no runtime for users to install (decided in the PRD). Two crates let the CLI, a future Action wrapper or other tools reuse the core. |
| tokio + reqwest (rustls) | Async HTTP | The standard Rust network stack. rustls avoids OpenSSL setup on Windows. Parallel policy-file fetches. |
| graphql_client | Typed GraphQL | Query/schema mismatches fail at compile time. One query covers PRs, reviews, threads and checks. REST would need 4–6 calls per PR. |
| rusqlite (`bundled`) | Local cache | Real SQL for medians and history. Bundled, so users need no system SQLite. |
| askama | HTML report | Templates are checked at compile time and edited as `.html` files, separate from the logic. |
| serde + toml | Config and rules | Standard. Human-editable. |
| clap | CLI parsing | Standard, with derive-based args. |
| thiserror (core), anyhow (cli) | Errors | Typed errors in the library, context-rich errors in the binary. |
| tracing | Logs (`--verbose`) | Structured logs. Token redaction is applied in one place. |
| wiremock + insta | Tests | Mock GraphQL responses; snapshot the report HTML and turn classifications. |
| cargo-dist | Releases | Windows, macOS and Linux binaries on each git tag. `cargo install` stays available. |

### Use Cases

```mermaid
graph LR
    A[Contributor] -->|contrib-baton run| R[Local report.html]
    A -->|contrib-baton doctor| D[Token/scope/DB check]
    B[GitHub Action, daily] -->|GITHUB_TOKEN + github.login in config| P[report on GitHub Pages]
    M[Community member] -->|PR to rules.toml| X[Better policy detection for all users]
```

- **Daily check:** the user runs `contrib-baton` and opens `report.html`. The sections are, in order: Your turn, Their turn, Claim now, Repo policies.
- **First run:** `doctor` reports any missing token scope by name. With no open PRs, "Your turn" shows an empty state.
- **Rate-limited run:** every section that finished renders. The failed sections show "incomplete: rate limited, resets HH:MM". Exit code 1.
- **Rule fix:** a contributor edits `rules.toml` and adds a labelled test case. No Rust knowledge is needed.

## 5. Alternatives Considered

### REST via octocrab
- **Pros:** an existing crate with ready methods; the easiest start.
- **Cons:** 4–6 calls per PR. With 30 PRs that's 150+ calls, and secondary rate limits become likely.
- **Why not:** the call count works against the < 60s goal and the rate-limit budget.

### JSON files, or no storage at all
- **Pros:** simple, and the files are human-readable.
- **Cons:** no queries for medians or history. Concurrent runs can corrupt files. With no storage, "new since last run" and the policy cache are impossible.
- **Why not:** R2, R4 and R5 need history and caching.

### Blocking HTTP (ureq)
- **Pros:** simpler code and faster builds.
- **Cons:** sequential fetches only.
- **Why not:** parallel policy-file fetches cut wall time on cache misses, and tokio + reqwest is the ecosystem standard, so crates and examples are plentiful.

### maud, or JSON + a JavaScript page
- **Pros:** maud is fully type-checked. JSON + JS gives one data file that other tools can use.
- **Cons:** maud pages can't be edited by designers. JSON + JS puts JavaScript in the report and means two places to keep in sync.
- **Why not:** askama keeps the HTML separate and checks it at compile time.

### Policy rules in Rust code
- **Pros:** simplest, with tests next to the rules.
- **Cons:** every rule fix needs a Rust PR and a new release.
- **Why not:** blocks community upkeep of policy detection, which is the most shareable part of the project.

### Do nothing
- **Pros:** no effort.
- **Cons:** contributors keep losing claims and missing turns. The gap in the tooling stays open.
- **Why not:** the problems in PROBLEMS.md already cost contributors real work: lost claims and removed contributions.

### Chosen: async Rust workspace, typed GraphQL, SQLite cache, askama, rules.toml
- **Why:** the fewest API calls, history for scoring, community-editable rules, and a single binary users can download.
- **Downsides accepted:** see section 7.

## 6. Cross-Cutting Concerns

- **Security:**
  - The token is read from an environment variable or `gh`. It's never written to the DB, the report, or the logs (redacted in the tracing layer).
  - The `github` module exposes only query functions.
  - A test asserts there is exactly one HTTP POST call site (to `/graphql`, query operations only) and no PUT/PATCH/DELETE anywhere.
  - All content fetched from GitHub is HTML-escaped by askama before rendering.
- **Privacy:**
  - No telemetry.
  - The report and the DB stay local unless the user publishes them through the Action.
  - The Action template warns that Pages output is public.
- **Observability:**
  - `--verbose` turns on tracing logs.
  - Each run writes a `runs` row with status, GraphQL cost and incomplete sections.
  - `doctor` shows the last 5 runs.

## 7. Risks & Trade-offs

| Risk | Impact | Mitigation |
|---|---|---|
| **Learning curve:** async Rust and GraphQL codegen learned at the same time | Schedule slip; the biggest risk | Phase 0 sets up the tooling before any logic. One module per PR, tests first. Turns and policy stay pure functions with no async. |
| **GitHub schema drift** breaks typed queries | Users' runs fail | A weekly scheduled CI job runs the real queries against the live API and opens an issue on failure. The schema file is updated deliberately. |
| **Rate limits** (primary or secondary) | Missing sections | Each query checks the budget. Stages fail independently, the partial report is marked, exit code is 1. Policy fetches are cached by blob OID. |
| **Classifier gives a false "safe" verdict** on a repo that bans AI | A user's work deleted or the user banned | Default to Unknown unless a rule explicitly matches. Unknown repos are shown with a "read CONTRIBUTING yourself" warning and link. Every verdict quotes its source line. The PRD targets ≥ 80% accuracy on a 50-repo labelled set. |
| **Claim detection misses** non-English or unusual phrasing | Recommends issues that are already taken | Phrases live in `rules.toml`. Assignee and linked-PR checks are the main filters; claim text is a secondary filter. |
| **`action_required` CI may not be exposed cleanly in GraphQL** | R2 inaccurate | Verify in Phase 1 against apache/datafusion#27837. Fallback: the REST `actions/runs?head_sha=` endpoint for that check only. |
| **Bundled SQLite and an async stack slow builds;** Windows needs the MSVC toolchain | Slow iteration on Windows dev machines | Phase 0 measures a clean build (target < 5 min) and an incremental build (< 30s). CI caches with `Swatinem/rust-cache`. |
| **Release CI (cargo-dist) upkeep** | Broken releases | Release only from tags. Dry-run releases in CI on PRs that touch release config. |
| **Rust limits casual contributors** compared with TypeScript | Fewer outside PRs | Prebuilt binaries for users. `rules.toml` lets people contribute without Rust. Good-first-issue labels from day one. |

## 8. Implementation Phases

Status (tick when the phase's "usable after" check passes):
- [x] Phase 0: Skeleton
- [x] Phase 1: Turn tracker (v0.1)
- [x] Phase 2: Policy + stack (v0.2)
- [ ] Phase 3: Issue finder + release (v0.3, launch bar)

### Phase 0: Skeleton
- A workspace with `contrib-baton-core` and `contrib-baton`. CI runs `cargo fmt --check`, `clippy -D warnings` and `test` on Linux and Windows.
- `store`: open, migrate with `user_version`, the `.bak` recovery path, and a test for each.
- `schema/github.graphql` pinned. One typed `viewer { login }` query.
- `contrib-baton doctor`: token source, scopes, rate limit, DB status.
- **Usable after:** `doctor` passes on the maintainer's machine. Clean and incremental build times are recorded.

### Phase 1: Turn tracker (v0.1)
- R1 `turns` state machine with table-driven tests (≥ 15 cases).
- R2 CI-limbo detection, verified against a real `action_required` PR.
- R7 askama report: Your turn and Their turn sections, an empty state, an incomplete-section banner.
- R8 test proving the code is read-only; token redaction test.
- **Usable after:** the maintainer's daily report replaces manual status checks.

### Phase 2: Policy + stack (v0.2)
- R5 `policy` + `rules.toml` + the blob-OID cache. A labelled fixture set of 50 repos, with accuracy printed in CI.
- R6 `stack` inference + config override.
- Report: the Repo policies section.
- **Usable after:** every watched repo shows a policy level with its quoted source.

### Phase 3: Issue finder + release (v0.3, launch bar)
- R3 `issues` collection + exclusion filters. R4 `score` with the input breakdown shown.
- Report: the Claim now section.
- cargo-dist release workflow. The weekly live-schema CI job.
- **Usable after:** a public v0.3.0 release with binaries for Windows, macOS and Linux. The README quick start works in < 2 min.

P1 items (nudge timer, stale claims, track record, Action + Pages template, release news) come after launch, in order of user demand.
