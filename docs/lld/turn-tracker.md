# Low-Level Design: Skeleton + Turn Tracker (Phase 0 and Phase 1)

**HLD:** [contrib-baton](../hlds/contrib-baton.md) · **PRD:** [PRD](../PRD.md)
**Author:** piyush15102003
**Date:** 2026-12-23
**Status:** Draft (review applied)
**Depends on:** none (first LLD)

Covers HLD §8 Phase 0 (workspace, CI, `store`, pinned schema, `doctor`) and Phase 1 (`turns`, CI-limbo detection, report skeleton, read-only guarantee). Policy, stack, issues and score get their own LLDs in Phases 2–3.

## 1. Traceability

Covered 59 · Deferred 4 · Contradicted 5 (4 agreed, 1 pending OK) · Review findings F1–F11 applied 2026-12-23

| ID | HLD § | Spec | Type | Status | Where |
|---|---|---|---|---|---|
| S-01 | §2 | Every open PR the user owes a response on appears, with days waiting; 0 YOUR_TURN > 72h unreported | REQ | Covered | §7.3 pagination fetches all pages; §7.5 report flags > 72h |
| S-02 | §2 | Full report < 60 s for ≤ 30 repos | REQ | Covered | §7.6 timeouts; §12 perf test |
| S-03 | §2 | < 100 GraphQL points per run | REQ | Covered | §6.2 cost math (~28 points per search page regardless of result count; ~30 per run for ≤ 50 PRs); §7.3 budget guard; logged per run |
| S-04 | §2 | Runs with only a GitHub token: no LLM, server or account | CON | Covered | §2, §10 |
| S-05 | §2 | Non-goal: no write actions on GitHub | NON | Covered | §7.2 single POST site; §12 read-only tests |
| S-06 | §2 | Non-goal: no AI in the core | NON | Covered | §10 (no LLM dependency in either `Cargo.toml`) |
| S-07 | §2 | Non-goal: no hosted service or telemetry | NON | Covered | §10 |
| S-08 | §2 | Non-goal: other forges, but items keyed by `forge` | NON | Covered | §4.1 `ItemKey.forge`; §5 `item_key` format |
| S-09 | §3 | A failed stage leaves the other sections rendered; failed section marked; exit 1 | RULE | Covered | §7.6 `run()`; §9 |
| S-10 | §4 | The CLI is a thin shell with no business logic | RULE | Covered | §3 (logic only in `core`); §7.7 |
| S-11 | §4 | Token from `GITHUB_TOKEN`, else `gh auth token`, else exit 2 with instructions | RULE | Covered | §7.7 `resolve_token` (adds `GH_TOKEN`, see A3) |
| S-12 | §4 | Exit codes: 0 complete, 1 partial, 2 config/token error | RULE | Covered | §9 |
| S-13 | §4 | Commands `run` (default) and `doctor` | REQ | Covered | §6.1 |
| S-14 | §4 | Every core module testable without the network | RULE | Covered | §7 (pure `turns`; `Client` takes a base URL for wiremock) |
| S-15 | §4 | `github`: typed `graphql_client` queries, schema pinned in `schema/github.graphql` | CON | Covered | §3, §6.2 |
| S-16 | §4 | Every query also requests `rateLimit { cost remaining resetAt }` | RULE | Covered | §6.2 (all three documents) |
| S-17 | §4 | The budget guard skips a stage when remaining points are below its estimated cost | RULE | Covered | §7.3 `Budget::allow` |
| S-18 | §4 | `store`: rusqlite (bundled), schema version in `PRAGMA user_version` | CON | Covered | §5 |
| S-19 | §4 | Disposable cache: corrupt or unknown version → `.bak`, fresh file, warning; a run is never blocked | RULE | Covered | §7.4 `Store::open` (adds in-memory fallback) |
| S-20 | §4 | `turns`: inputs reviews, threads, check suites, mergeable, comments; output YourTurn / TheirTurn / Unknown plus time in state; pure function | RULE | Covered | §4.1, §7.1 |
| S-21 | §4 | PR query paged, 50 per page | DEC | Covered | §6.2 `first: 50` |
| S-22 | §4 | Run writes `latency_samples` and `seen_items` | RULE | Covered | §7.4, §7.6 |
| S-23 | §4 | `runs` row per run with status, cost and incomplete sections | RULE | Covered | §5 `runs`; §7.6 |
| S-24 | §4 | `runs` columns as in the HLD data model | REQ | Covered | §5 |
| S-25 | §4 | `latency_samples` table | REQ | Covered | §5 (adds `subject_id`, nullable `hours`; see A6) |
| S-26 | §4 | `seen_items` keyed `forge:owner/name#num`, `first_seen_run` FK | REQ | Covered | §5 |
| S-27 | §4 | Everything in the DB can be re-fetched | RULE | Covered | §5 header; §7.4 |
| S-28 | §4 Tech | Rust 2024 edition, cargo workspace with two crates | CON | Covered | §3 |
| S-29 | §4 Tech | tokio + reqwest with rustls | CON | Covered | §3 dependencies |
| S-30 | §4 Tech | askama for HTML | CON | Covered | §7.8 |
| S-31 | §4 Tech | serde + toml for config | CON | Covered | §6.3 |
| S-32 | §4 Tech | clap derive | CON | Covered | §6.1 |
| S-33 | §4 Tech | thiserror in core, anyhow in cli | CON | Covered | §7.2, §7.7 |
| S-34 | §4 Tech | tracing with `--verbose`; token redaction in one place | RULE | Covered | §7.2 `Token` newtype (the one place); §10 |
| S-35 | §4 Tech | wiremock + insta for tests | CON | Covered | §12 |
| S-36 | §4 Use cases | Report sections in order: Your turn, Their turn (Claim now, Repo policies later) | REQ | Covered | §7.8 (Phase 1 renders the first two) |
| S-37 | §4 Use cases | First run: `doctor` names any missing scope; empty Your-turn state | REQ | Covered | §7.9; §7.6 `run` also warns in the report (F5); §7.8 empty state |
| S-38 | §4 Use cases | Rate-limited run: "incomplete: rate limited, resets HH:MM", exit 1 | REQ | Covered | §7.8 banner; §9 |
| S-39 | §6 | Token never written to the DB, report or logs | RULE | Covered | §7.2 `Token`; §12 redaction tests |
| S-40 | §6 | `github` exposes only query functions | RULE | Covered | §7.2 |
| S-41 | §6 | All GitHub content HTML-escaped by askama | RULE | Covered | §7.8 (no `\|safe` on fetched data); §12 XSS test |
| S-42 | §6 | Report and DB stay local | RULE | Covered | §10 |
| S-43 | §6 | `doctor` shows the last 5 runs | REQ | Covered | §7.9 |
| S-44 | §7 | Learning-curve risk: turns pure with no async; one module per PR; tests first | RISK | Covered | §7.1; §14 build order |
| S-45 | §7 | Rate limits: each query checks the budget; stages fail independently | RISK | Covered | §7.3, §7.6 |
| S-46 | §7 | `action_required` may not be exposed in GraphQL; verify on apache/datafusion#27837; REST fallback `actions/runs?head_sha=` | RISK | Covered | §7.3 detection; §12 live-fixture task; §13 Q1 |
| S-47 | §7 | Builds: clean < 5 min, incremental < 30 s, measured in Phase 0; CI uses `Swatinem/rust-cache` | REQ | Covered | §6.4 CI; §14 |
| S-48 | §8 P0 | CI: `fmt --check`, `clippy -D warnings`, `test` on Linux and Windows | REQ | Covered | §6.4 |
| S-49 | §8 P0 | `store` tests for open, migrate and `.bak` recovery | REQ | Covered | §12 |
| S-50 | §8 P0 | Pinned schema plus one typed `viewer { login }` query | REQ | Covered | §6.2 `Viewer` |
| S-51 | §8 P0 | `doctor`: token source, scopes, rate limit, DB status | REQ | Covered | §7.9 |
| S-52 | §8 P1 | `turns` table-driven tests, ≥ 15 cases | REQ | Covered | §12 (20 cases listed) |
| S-53 | §8 P1 | CI limbo verified against a real `action_required` PR | REQ | Covered | §12 live-fixture task; shown on every row via `ci_limbo_since` (§4.2, F1) |
| S-54 | §8 P1 | Report: Your turn, Their turn, empty state, incomplete banner | REQ | Covered | §7.8 |
| S-55 | §8 P1 | Read-only test; token redaction test | REQ | Covered | §12 |
| S-56 | PRD R2 | Repo's median time-to-CI-approval shown when ≥ 5 samples | REQ | Covered | §7.4 `approval_median`; §7.6 samples every ACTION_REQUIRED suite (F1); §7.8 bias-aware wording (F4) |
| S-57 | PRD R7 | One self-contained file; works offline; light/dark; readable on mobile | REQ | Covered | §7.8 |
| S-58 | PRD R1 | Unknown is shown as UNKNOWN, never guessed | RULE | Covered | §7.1 rule 0 |
| S-59 | README | License chosen before the first code | CON | Covered | §3 (`MIT OR Apache-2.0`, two files) |
| S-60 | §4 | `rules.toml` bundling, override and validation | RULE | Deferred | Phase 2 `policy` LLD. Not needed by the turn tracker. |
| S-61 | §6 | The Action template warns that Pages output is public | RULE | Deferred | P1 Action-template work. This LLD only makes the Action *possible* (S-63). |
| S-68 | PRD Goal 1 | Issues where the user owes a response (e.g. a maintainer replied on a claimed issue) | REQ | Deferred | P1 R10 stale-claims LLD. v1 measures Goal 1 on PRs; PRD annotated (review F7). |
| S-62 | §7 | Weekly live-schema CI check | RISK | Deferred | Phase 3 per the HLD. Until then, drift shows up as a failed run with a GraphQL error. |
| S-63 | §4 Use cases | Action runs "with GITHUB_TOKEN secret" (via `viewer`) | DEC | **Contradicted, agreed** | `viewer` is a bot in Actions. PRs are found by search on a login from config or `--login` (§6.2, §7.7). Agreed 2026-12-23. |
| S-64 | §4 Data flow | "viewer open PRs" query | DEC | **Contradicted, agreed** | Replaced by `search(is:pr is:open author:LOGIN)` (§6.2). Agreed 2026-12-23. |
| S-65 | §4 rules.toml | Local files under `~/.config/contrib-baton/` | CON | **Contradicted, agreed** | Platform-native dirs via the `dirs` crate, plus `CONTRIB_BATON_HOME` (§6.3). Agreed 2026-12-23. |
| S-66 | §6 | "No REST POST/PATCH/PUT/DELETE in the codebase" | RULE | **Contradicted, agreed** | GraphQL queries are themselves HTTP POST. Restated: exactly one POST call site, to `/graphql`, sending only `query` operations; no PUT, PATCH or DELETE anywhere (§7.2, §12). Agreed 2026-12-23. |
| S-67 | §4 Data flow | Rate budget: PRs cost 1–3 points | REQ | **Contradicted, pending OK** | GitHub's cost formula charges by the requested `first`/`last` limits, not by results: ~28 points per search page however many PRs it returns, so ~30 per run for ≤ 50 PRs (§6.2). Still well under the 100-point goal (S-03). The HLD asked for this to be checked in Phase 1. |

**Out of scope for this LLD** (owned elsewhere): `policy`, `stack`, `issues` and `score` modules; Claim now and Repo policies report sections; `repo_policy` table (Phase 2 migration v2); cargo-dist releases; schema-drift CI. **Deferred, not dropped:** PRD Goal 1 says "every open PR/**issue** where the contributor owes a response", but R1 and the HLD cover PRs only. Issue turns are deferred to the P1 R10 (stale claims) LLD; see S-68. The PRD now says v1 measures Goal 1 on PRs.

## 2. Scope & Boundaries

**Owns:**
- the cargo workspace, licenses and CI
- config and token resolution
- `github` client with the PR search, `Viewer` and `SuiteStarts` queries
- `store` (migration v1: `runs`, `seen_items`, `latency_samples`)
- `turns` classification
- CI-limbo detection and approval-time sampling
- the `run` orchestration
- the report template (Your turn and Their turn only)
- `doctor`
- exit codes

**Does not own:**
| Concern | Owner | Contract this feature leaves for it |
|---|---|---|
| AI-policy classification, `rules.toml` | Phase 2 `policy` LLD | `Store` migration list is append-only, so v2 adds `repo_policy`. `ReportModel.sections` already supports extra sections. |
| Stack inference | Phase 2 `stack` LLD | none |
| Issue candidates and score | Phase 3 LLDs | `latency_samples.kind` already allows `first_review` |
| Visual design of the report | pipeline `ui` stage | §7.8 fixes the structure and safety rules only |
| Releases, schema-drift job | Phase 3 | none |

**Requires first:** nothing. This is the first code in the repository.

## 3. Package Structure

```
contrib-baton/
├── Cargo.toml                    workspace: members = ["crates/*"], resolver = "3",
│                                 [workspace.package] edition = "2024", license = "MIT OR Apache-2.0"
├── rust-toolchain.toml           channel = "1.96" (pins MSRV for CI and contributors; see A1)
├── LICENSE-MIT, LICENSE-APACHE   official texts, unmodified
├── .github/workflows/ci.yml      §6.4
├── .github/pull_request_template.md   checklist: read-only, no LLM crates, tests added, AI-use disclosure (§10)
├── schema/github.graphql         GitHub public schema, pinned; updated only on purpose
├── crates/core/                  package "contrib-baton-core" (lib)
│   ├── Cargo.toml                graphql_client, reqwest{rustls-tls,json}, tokio, rusqlite{bundled},
│   │                             serde, serde_json, chrono{serde}, thiserror, tracing, url, dirs
│   ├── graphql/
│   │   ├── viewer.graphql        §6.2
│   │   ├── search_open_prs.graphql
│   │   └── suite_starts.graphql
│   ├── src/
│   │   ├── lib.rs                pub mod declarations; pub use run::{run, RunConfig}
│   │   ├── model.rs              §4.1 domain types (PrSnapshot, Turn, …)
│   │   ├── turns.rs              §7.1 pure classifier
│   │   ├── github/
│   │   │   ├── mod.rs            pub Client, Token, GithubError
│   │   │   ├── client.rs         the ONLY HTTP call site (§7.2)
│   │   │   ├── queries.rs        #[derive(GraphQLQuery)] structs
│   │   │   ├── convert.rs        GraphQL response → PrSnapshot (marks `partial`)
│   │   │   └── budget.rs         §7.3
│   │   ├── store/
│   │   │   ├── mod.rs            Store API (§7.4)
│   │   │   └── migrations.rs     MIGRATIONS: &[&str], index = version - 1
│   │   ├── run.rs                §7.6 orchestration → ReportModel
│   │   └── report_model.rs       §4.2
│   └── tests/
│       ├── turns_cases.rs        table-driven (§12)
│       ├── store.rs
│       ├── github_mock.rs        wiremock
│       ├── readonly.rs           §12 read-only guarantee
│       └── fixtures/*.json       recorded GraphQL responses (tokens scrubbed)
└── crates/cli/                   package "contrib-baton" (bin)
    ├── Cargo.toml                contrib-baton-core, clap{derive}, askama, anyhow, toml,
    │                             tracing-subscriber, tokio{rt-multi-thread,macros}
    ├── templates/report.html     §7.8
    ├── src/
    │   ├── main.rs               parse args → dispatch → exit code (§9)
    │   ├── args.rs               §6.1
    │   ├── config.rs             §6.3
    │   ├── token.rs              §7.7 resolve_token
    │   ├── doctor.rs             §7.9
    │   └── render.rs             askama → atomic write
    └── tests/
        ├── exit_codes.rs         assert_cmd against a wiremock server
        └── report_snapshot.rs    insta snapshots of rendered HTML
```

## 4. Data Model

### 4.1 Domain types (`core/src/model.rs`)

Plain structs filled by `github::convert`, consumed by `turns`. No GraphQL types leak past `convert.rs`. That keeps `turns` testable from hand-written fixtures.

| Type | Fields | Notes |
|---|---|---|
| `ItemKey` | `forge: Forge` (enum, only `GitHub`), `repo: String` (`owner/name`), `number: u32` | `Display` = `github:owner/name#123` (S-08) |
| `Actor` | `login: String`, `is_bot: bool` | `is_bot` = GraphQL `__typename == "Bot"` or login ends with `[bot]` |
| `PrSnapshot` | `key`, `title`, `url`, `is_draft`, `created_at`, `updated_at`, `mergeable: Mergeable`, `review_decision: Option<ReviewDecision>`, `opinionated: Vec<Review>` (latest opinionated review **per reviewer**), `commented: Vec<Review>` (last 10 COMMENTED reviews), `threads: Vec<ThreadTail>`, `threads_truncated: bool`, `comments: Vec<Comment>`, `head: Option<HeadCommit>`, `partial: Option<String>` | `partial` = name of a missing field when GraphQL returned errors for this node, **or** a window that may hide data (see §11). It forces `Unknown`. |
| `Mergeable` | `Mergeable \| Conflicting \| Unknown` | GitHub computes this lazily, so `Unknown` is normal and is **not** treated as a conflict |
| `Review` | `author: Actor`, `state: ReviewState` (`Approved`, `ChangesRequested`, `Commented`, `Dismissed`, `Pending`), `submitted_at: Option<DateTime<Utc>>` | `Pending` reviews are ignored |
| `ThreadTail` | `resolved: bool`, `last_author: Actor`, `last_at: DateTime<Utc>` | only the last comment of each thread is fetched |
| `Comment` | `author: Actor`, `created_at` | last 10 issue comments |
| `HeadCommit` | `oid: String`, `committed_date`, `suites: Vec<CheckSuite>` | `committed_date` is the committer date, so it moves on rebase and force-push |
| `CheckSuite` | `id: String` (node ID), `name: String` (workflow name or app slug), `status`, `conclusion: Option<Conclusion>`, `created_at`, `updated_at` | `Conclusion` includes `ActionRequired` |
| `Turn` | `YourTurn { reason: YourReason, since, since_exact: bool }` · `TheirTurn { reason: TheirReason, since, since_exact: bool }` · `Unknown { missing: String }` | `since_exact = false` when GitHub gives no event time (conflicts use `updated_at`). The report shows "~". |
| `YourReason` | `Conflict`, `CiFailing { suites: Vec<String> }`, `ChangesRequested { by: String }`, `UnresolvedThreads { count: u32, truncated: bool }`, `NewComment { by: String }`, `Draft` | The order here is the report sort priority |
| `TheirReason` | `CiApproval`, `AwaitingMerge`, `ReReview`, `AwaitingReview` | |

All timestamps are `chrono::DateTime<Utc>`. GraphQL `DateTime` and `URI` are mapped to `String` in `queries.rs` and parsed in `convert.rs`; a parse failure sets `partial`.

### 4.2 Report model (`core/src/report_model.rs`)

```rust
pub struct ReportModel {
    pub generated_at: DateTime<Utc>,
    pub login: String,
    pub sections: Vec<Section>,          // Phase 1: YourTurn, TheirTurn
    pub your_turn: Vec<PrRow>,           // sorted: reason priority, then waiting desc
    pub their_turn: Vec<PrRow>,          // sorted: waiting desc
    pub unknown: Vec<PrRow>,             // shown last, never hidden (S-58)
    pub graphql_cost: u32,
    pub warnings: Vec<String>,           // e.g. ".bak recovery", "search capped at 1000"
}
pub struct Section { pub kind: SectionKind, pub status: SectionStatus }
pub enum SectionStatus { Complete, Incomplete { reason: String, resets_at: Option<DateTime<Utc>>, fetched: u32, total: u32 } }
pub struct PrRow {
    pub key: ItemKey, pub title: String, pub url: String, pub turn: Turn,
    pub waiting_hours: f64,              // max(0, now - since); clamped for clock skew
    pub over_72h: bool,                  // YourTurn only (S-01)
    pub change: Change,                  // New | StateChanged | Same, from seen_items
    pub ci_limbo_since: Option<DateTime<Utc>>, // earliest head suite with ACTION_REQUIRED, on ANY row (review F1)
    pub repo_ci_wait: Option<ObservedWait>,    // rows with ci_limbo_since only, ≥ 5 samples (S-56)
}
pub struct ObservedWait { pub median_hours: f64, pub samples: u32 } // biased sample, see §7.8 wording (review F4)
```

## 5. Migrations

The DB is a **disposable cache** (S-19, S-27): every row can be re-fetched, and losing the file costs only change markers and approval-time history. That is the reason recovery may delete it without asking.

Migrations live in `store/migrations.rs` as an append-only array. `user_version` = number of migrations applied. Never edit a shipped migration; add a new one.

**v1**
```sql
CREATE TABLE runs (
  id                  INTEGER PRIMARY KEY AUTOINCREMENT,
  started_at          TEXT    NOT NULL,                 -- RFC 3339 UTC
  finished_at         TEXT,
  status              TEXT    NOT NULL CHECK (status IN ('running','complete','partial','failed')),
  graphql_cost        INTEGER NOT NULL DEFAULT 0,
  incomplete_sections TEXT    NOT NULL DEFAULT '[]',    -- JSON array of section names
  tool_version        TEXT    NOT NULL
);

CREATE TABLE seen_items (
  item_key       TEXT    PRIMARY KEY,                   -- 'github:owner/name#123'
  kind           TEXT    NOT NULL CHECK (kind IN ('pr','issue')),
  first_seen_run INTEGER NOT NULL REFERENCES runs(id),
  last_seen_run  INTEGER NOT NULL REFERENCES runs(id),
  last_state     TEXT    NOT NULL                       -- e.g. 'your:changes_requested'
);

CREATE TABLE latency_samples (
  kind        TEXT    NOT NULL CHECK (kind IN ('first_review','ci_approval')),
  subject_id  TEXT    NOT NULL,     -- check-suite node ID for ci_approval
  repo        TEXT    NOT NULL,
  pr_number   INTEGER NOT NULL,
  started_at  TEXT    NOT NULL,     -- suite created_at
  hours       REAL,                 -- NULL = still waiting; set once approval is observed
  observed_at TEXT    NOT NULL,
  PRIMARY KEY (kind, subject_id)
);
CREATE INDEX idx_latency_repo ON latency_samples (repo, kind) WHERE hours IS NOT NULL;
```
Connection pragmas on every open: `journal_mode=WAL`, `busy_timeout=5000`, `foreign_keys=ON`.

**v2 (Phase 2, not built here):** `repo_policy`, as in the HLD data model.

## 6. Contracts

### 6.1 CLI

```
contrib-baton [run] [--out PATH] [--login LOGIN] [--config PATH] [--verbose]
contrib-baton doctor [--config PATH] [--verbose]
```
- `run` is the default subcommand.
- `--out` defaults to `report.html` in the current directory.
- Output: one summary line on stdout: `wrote report.html — 3 your turn, 7 their turn, 0 unknown (17 GraphQL points)`.
- Warnings go to stderr. Logs go to stderr only with `--verbose` (`tracing` at `debug`).

### 6.2 GitHub GraphQL documents (`crates/core/graphql/`)

All three request `rateLimit` (S-16). Custom scalars `DateTime`, `URI`, `GitObjectID` and `ID` are mapped to `String`.

**`viewer.graphql`**: used for login resolution and by `doctor`.
```graphql
query Viewer { viewer { login } rateLimit { cost remaining resetAt limit } }
```

**`search_open_prs.graphql`**: `$q = "is:pr is:open archived:false author:{login} sort:created-asc"`. Created-ascending order is stable while paging; `updated` order shifts between pages and can skip PRs.
```graphql
query SearchOpenPrs($q: String!, $after: String) {
  rateLimit { cost remaining resetAt }
  search(type: ISSUE, query: $q, first: 50, after: $after) {
    issueCount
    pageInfo { hasNextPage endCursor }
    nodes {
      __typename
      ... on PullRequest {
        number title url isDraft createdAt updatedAt mergeable reviewDecision
        repository { nameWithOwner }
        latestOpinionatedReviews(first: 20) { totalCount nodes { author { __typename login } state submittedAt } }
        reviews(last: 10, states: [COMMENTED]) { nodes { author { __typename login } submittedAt } }
        reviewThreads(first: 50) { totalCount nodes { isResolved
          comments(last: 1) { nodes { author { __typename login } createdAt } } } }
        comments(last: 10) { nodes { author { __typename login } createdAt } }
        commits(last: 1) { nodes { commit { oid committedDate
          checkSuites(first: 20) { nodes { id status conclusion createdAt updatedAt
            app { slug } workflowRun { workflow { name } } } } } } }
      }
    }
  }
}
```
**Cost** (GitHub: total connection requests ÷ 100, computed from the **requested** `first`/`last` limits, not from how many nodes come back): 1 search + 50×5 PR connections (opinionated reviews, commented reviews, threads, comments, commits) + 50×50 thread-comment connections + 50×1 suite connections = 2,801 → **~28 points per page, whether it returns 3 PRs or 50**. A run for ≤ 50 PRs ≈ 28 + 1 (`Viewer`) + 1 (`SuiteStarts`) ≈ **30 points**. That revises HLD S-67 upward and stays inside the 100-point goal. (Review F3 corrected an earlier "~17 for 30 PRs", which wrongly scaled cost by result count.)

**`suite_starts.graphql`**: used only for suites the DB holds as pending approval (§7.6).
```graphql
query SuiteStarts($ids: [ID!]!) {
  rateLimit { cost remaining resetAt }
  nodes(ids: $ids) { __typename ... on CheckSuite { id conclusion
    checkRuns(first: 1) { nodes { startedAt } } } }
}
```

### 6.3 Config file (`config.toml`)

Location: `CONTRIB_BATON_HOME/config.toml` if set, else `dirs::config_dir()/contrib-baton/config.toml`:
- Linux: `~/.config/contrib-baton/`
- macOS: `~/Library/Application Support/contrib-baton/`
- Windows: `%APPDATA%\contrib-baton\`

Cache: `CONTRIB_BATON_HOME/cache.db`, else `dirs::cache_dir()/contrib-baton/cache.db`. The decision is recorded at S-65.

A missing file means all defaults. **Every key is optional in Phase 1:**
```toml
[github]
login = "octocat"     # required when the token isn't a user token (GitHub Actions)

[report]
out = "report.html"
```
Unknown keys → warning (forward-compatible). Invalid TOML → exit 2 with file, line and column. Precedence: CLI flag > config > default.

Hidden test-only override: `CONTRIB_BATON_API_URL`, the GraphQL endpoint used by wiremock tests. It isn't documented in `--help`.

### 6.4 CI (`.github/workflows/ci.yml`)

- **Trigger:** `push` to `main` and `pull_request`.
- **Matrix:** `ubuntu-latest`, `windows-latest`.
- **Steps:**
  1. checkout
  2. toolchain from `rust-toolchain.toml`
  3. `Swatinem/rust-cache@v2`
  4. `cargo fmt --all --check`
  5. `cargo clippy --all-targets -- -D warnings`
  6. `cargo test --all`
- **No secrets.** Tests never touch the live API. The live check in §12 is a manual, recorded-fixture task.

## 7. Module Design

### 7.1 `turns::classify` (pure, sync)

```rust
pub fn classify(pr: &PrSnapshot, me: &str) -> Turn // no `now`: no rule reads the clock
```

`my_last_activity` = latest of:
- the head `committed_date`
- my latest comment
- my latest non-pending review
- my latest thread comment

Bots are ignored as *people* (rules 3–5) but their CI suites count (rule 2).

**The first rule that matches wins:**

| # | Condition | Result | `since` |
|---|---|---|---|
| 0 | `pr.partial` is set | `Unknown { missing }` | n/a. **Never guess** (S-58) |
| 1 | `mergeable == Conflicting` | `YourTurn(Conflict)` | `updated_at`, `since_exact = false` |
| 2 | Any head suite's conclusion is `Failure`, `TimedOut` or `StartupFailure` | `YourTurn(CiFailing{names})` | latest failing suite `updated_at` |
| 3 | A non-bot reviewer's entry in `opinionated` is `ChangesRequested` with `submitted_at > my_last_activity` | `YourTurn(ChangesRequested{by})` | that `submitted_at` |
| 4 | Count of unresolved threads whose `last_author` is someone else, not a bot, **and whose `last_at > my_last_activity`** is > 0 | `YourTurn(UnresolvedThreads{count, truncated})` | latest such `last_at` |
| 5 | The latest non-bot entry in `comments` or `commented` by someone else is newer than `my_last_activity` | `YourTurn(NewComment{by})` | its time |
| 6 | `is_draft` | `YourTurn(Draft)` | `my_last_activity` |
| 7 | Any head suite's conclusion is `ActionRequired` | `TheirTurn(CiApproval)` | earliest such suite `created_at` |
| 8 | `review_decision == Approved` | `TheirTurn(AwaitingMerge)` | latest `Approved` `submitted_at` |
| 9 | Some reviewer's entry in `opinionated` is `ChangesRequested`, older than `my_last_activity` | `TheirTurn(ReReview)` | `my_last_activity` |
| 10 | otherwise | `TheirTurn(AwaitingReview)` | `max(my_last_activity, created_at)` |

**Why this order:**
- Everything the user can act on (rules 1–6) beats everything they must wait for (7–10). A PR that's both approval-blocked and conflicted is still the user's move.
- Drafts come after real blockers, as decided.
- `Unknown` comes first so that missing data can never be read as "their turn". A wrong "their turn" is exactly the dropped turn the PRD's goal forbids.

**Sharp edges, to keep in code comments:**
- Rule 4 only sees the first 50 threads (`threads_truncated`). The count shows "50+".
- Rules 3 and 9 read `latestOpinionatedReviews`, which keeps one review per reviewer, so a busy PR can't push an old CHANGES_REQUESTED out of a time window (review F6). More than 20 reviewers → `partial`.
- Rule 5 reads the last 10 comments and last 10 COMMENTED reviews. If either window is **full of bot entries**, an older human comment could be hidden, so `convert` sets `partial = "comment window full of bots"` and the PR shows as Unknown instead of a guess.
- Rule 5 uses timestamps, not text. "Question addressed to the user" (PRD R1) is approximated as "someone else spoke after you did". Reading comment text would need NLP, which the non-goals exclude.

### 7.2 `github::Client`: the read-only boundary

```rust
pub struct Token(String);                    // Debug/Display print "Token(***)"; no getter but `expose()` (pub(crate))
pub struct Client { http: reqwest::Client, endpoint: Url, token: Token, last_scopes: Mutex<Option<String>> }
impl Client {
    pub fn new(token: Token, endpoint: Url) -> Result<Self, GithubError>;
    pub async fn viewer(&self) -> Result<ViewerInfo, GithubError>;
    pub async fn open_prs(&self, login: &str, budget: &mut Budget) -> Result<OpenPrs, GithubError>; // Err only for Unauthorized
    // pub struct OpenPrs { pub prs: Vec<PrSnapshot>, pub total: u32 /* issueCount */, pub stopped: Option<GithubError> }
    pub async fn suite_starts(&self, ids: &[String], budget: &mut Budget) -> Result<Vec<SuiteStart>, GithubError>;
    pub fn token_scopes(&self) -> Option<String>; // X-OAuth-Scopes header from the last response
}
async fn post_query<Q: GraphQLQuery>(&self, vars: Q::Variables) -> Result<Response<Q::ResponseData>, GithubError>; // private
```

- **The read-only guarantee (S-05, S-40, S-66):**
  - `post_query` is the **only** function in the workspace that calls `reqwest`. It is private, sends to `self.endpoint` only, and is generic over `GraphQLQuery`.
  - Every `.graphql` document is a `query`, enforced by a test (§12).
  - The REST fallback for S-46, if it's ever needed, is a second private function restricted to `GET`.
- **Token (S-34, S-39):**
  - `Token` is the one place redaction happens. It doesn't implement `Serialize`.
  - The auth header is built with `HeaderValue::set_sensitive(true)`.
  - `tracing` fields never take a `Token` by value.
- **HTTP:**
  - `User-Agent: contrib-baton/{version}`
  - 30 s timeout per request
  - one retry after 2 s on 502/503/504 or a transport timeout
  - no other retries
- **Error mapping (`GithubError`, thiserror):**

| Response | Error | Fatal? |
|---|---|---|
| 401 | `Unauthorized` | yes, exit 2 |
| 403/429 with `x-ratelimit-remaining: 0` or GraphQL `type: RATE_LIMITED` | `RateLimited { resets_at }` | no, section incomplete |
| 403 with `retry-after` (secondary limit) | `RateLimited { resets_at: now + retry-after }` | no |
| other non-2xx | `Http { status }` | no |
| GraphQL `errors` with no `data` | `Graphql { messages }` | no |
| GraphQL `errors` **with** `data` | not an error: affected nodes get `partial` | no |
| transport error after retry | `Transport` | no |

### 7.3 Pagination, budget guard, CI-limbo detection

- **Pagination:**
  - `open_prs` loops `SearchOpenPrs` pages until `hasNextPage == false`, deduplicating by `ItemKey`.
  - A non-fatal error on page *n* **keeps pages 1…n−1**: it returns `Ok(OpenPrs { prs: so_far, total: issueCount, stopped: Some(err) })`. Only `Unauthorized` returns `Err` (review F2; HLD §3 "every section that finished renders").
  - If `issueCount > 1000`, GitHub's search cap, it returns what it got plus warning `search capped at 1000 open PRs`.
- **Budget guard:**
  - `Budget { remaining: Option<u32>, resets_at: Option<DateTime<Utc>>, last_cost: u32 }`.
  - `allow(est)` returns `Err(BudgetExhausted { resets_at })` when `remaining` is known and `< est`.
  - The estimate is `last_cost`, or 30 before the first page.
  - Every response updates the budget from its `rateLimit`.
- **CI-limbo detection (S-46):**
  - A head check suite with `conclusion == ACTION_REQUIRED`.
  - This is unverified until the Phase 1 live check against apache/datafusion#27837 (§12).
  - If GraphQL turns out not to expose it, add the `GET /repos/{o}/{r}/actions/runs?head_sha=` fallback for PRs whose suites are all queued with no runs. That decision is §13 Q1.

### 7.4 `store::Store`

```rust
pub struct Store { conn: rusqlite::Connection, pub recovery: Option<String> }
impl Store {
    pub fn open(path: &Path) -> Store;                         // infallible by design (S-19)
    pub fn begin_run(&self, now) -> RunId;
    pub fn finish_run(&self, id, status, cost, incomplete: &[SectionKind]);
    pub fn record_seen(&self, run: RunId, rows: &[(ItemKey, String /*state*/)]) -> HashMap<ItemKey, Change>;
    pub fn pending_approvals(&self) -> Vec<PendingApproval>;   // hours IS NULL
    pub fn upsert_pending(&self, suite_id, repo, pr, started_at, now);
    pub fn resolve_approval(&self, suite_id, hours, now);
    pub fn approval_median(&self, repo: &str) -> Option<ObservedWait>; // {median_hours, samples} // None if < 5 samples; median computed in Rust
    pub fn last_runs(&self, n: usize) -> Vec<RunSummary>;      // doctor (S-43)
}
```

**`open`:**
1. Open the file and apply the pragmas.
2. Run `PRAGMA quick_check`.
3. Read `user_version`:
   - `< len(MIGRATIONS)`: apply the missing migrations in one transaction.
   - `> len`: the file is from a newer binary, so recover.
   - Any SQLite error, or `quick_check != "ok"`: recover.
4. **Recover:**
   - Rename `cache.db`, `-wal` and `-shm` to `*.bak`, replacing older backups.
   - Create a fresh file.
   - Set `recovery = "cache was reset: <reason>"`.
5. If even a fresh file fails (read-only disk), use `Connection::open_in_memory()` and set `recovery` to say so.

**A run is never blocked by the cache.** Change markers and medians simply start empty.

### 7.5 Change markers and the 72-hour flag

- `record_seen` returns, for each item:
  - `New`: not in `seen_items`, and at least one earlier run exists. On the very first run nothing is marked new.
  - `StateChanged`: `last_state` differs.
  - `Same`: otherwise.
- `over_72h = turn is YourTurn && waiting_hours > 72`. These rows get a visual marker, and the summary line counts them.

### 7.6 `run()` orchestration (async)

```rust
pub struct RunConfig { pub token: Token, pub login: Option<String>, pub db_path: PathBuf,
                       pub endpoint: Url, pub now: DateTime<Utc> /* injectable for tests */ }
pub async fn run(cfg: RunConfig) -> Result<ReportModel, FatalError>
```
```
store  = Store::open(db_path); run_id = store.begin_run(now)
client = Client::new(token, endpoint)?
login  = cfg.login or client.viewer().login
         if viewer fails with Unauthorized → FatalError::Auth
         if viewer login ends with "[bot]" or viewer is forbidden → FatalError::LoginRequired
budget = Budget::new()
if client.token_scopes() is Some(s) and "repo" not in s:      # classic token without repo (F5)
    warnings += "Private repos not included: token lacks scope `repo`"
prs    = client.open_prs(login, &mut budget)
         Err(Unauthorized) → FatalError::Auth
         Ok(OpenPrs { prs, total, stopped: Some(e) }) →
             keep prs; mark YourTurn+TheirTurn Incomplete { reason: e, fetched: prs.len(), total }
turns  = prs.map(|pr| classify(pr, login, now))
# CI-approval samples (S-56): best effort, never marks a section incomplete
for each pr, for each head suite with conclusion ACTION_REQUIRED:      # every PR, not just TheirTurn (F1)
    store.upsert_pending(suite.id, repo, number, suite.created_at, now)
pending = store.pending_approvals()
if pending non-empty and budget.allow(≈1 + len/100):
    for s in client.suite_starts(ids):
        if s.conclusion != ACTION_REQUIRED and s.first_run_started_at present:
            store.resolve_approval(s.id, hours(started_at - pending.started_at))
changes = store.record_seen(run_id, prs.map(key, state_code(turn)))
model   = build ReportModel (sort; medians via approval_median; warnings += store.recovery)
store.finish_run(run_id, Complete|Partial, budget.total_cost, incomplete)
# RunGuard: created right after begin_run; its Drop calls finish_run(run_id, Failed, …)
# unless disarmed by the line above, so every FatalError path records `failed` (F8)
```
The orchestration holds no rules of its own. Classification is in `turns`, and persistence is in `store`.

### 7.7 CLI pieces (`crates/cli`)

**Token resolution.** `resolve_token() -> Result<(Token, TokenSource), TokenError>` tries, in order:
1. `GITHUB_TOKEN`
2. `GH_TOKEN`
3. `gh auth token`, run with a 5 s timeout. A missing binary, a non-zero exit or empty output means "no token".

If none is found, exit 2 with this message:
```
No GitHub token found. Set GITHUB_TOKEN, or run `gh auth login`.
Public repos need no scopes; private repos need `repo`.
```
`TokenSource` (env name or `gh`) is shown by `doctor`. The token itself never is.

**`main`.** Builds `RunConfig` and calls `core::run`. Renders via `render.rs`. Maps the result to an exit code (§9). No logic beyond wiring (S-10).

### 7.8 Report template (`templates/report.html`)

- **One file.** CSS is inline in `<style>`. No external fonts, scripts or images, so it works offline (S-57). Since v0.3.1 the display font (Departure Mono, OFL) is embedded as one `data:font/woff2` URL; the offline test allows exactly that one `url(` and nothing else. Visual rules live in `DESIGN.md`.
- **Theme and layout.** Light/dark via `prefers-color-scheme`. A single-column layout under 600 px.
- **Escaping.** askama escapes by default. `|safe` is **forbidden** on anything from `ReportModel` (S-41). Enforced by two tests: one fails if any file in `templates/` contains `|safe`, and one renders a `<script>` title (§12) (F10).
- **Structure, in order:**
  1. a header with the login and generated time
  2. warnings
  3. **Your turn**
  4. **Their turn**
  5. **Unknown**, if any rows

  Each section either:
  - shows the incomplete banner **above whatever rows were fetched**, `Incomplete: fetched 100 of 143 PRs — rate limited, resets 14:20` in local time (S-38; PRD "with what was skipped"), or
  - shows rows, or
  - shows its empty state, e.g. `Nothing waiting on you.` (S-37).
- **Row contents:**
  - repo#number, linked
  - title
  - reason in words, e.g. "changes requested by alice"
  - waiting time ("3d 4h"; "~" when `since_exact = false`)
  - change badge
  - over-72h marker
  - CI-approval badge with its age on **any** row where `ci_limbo_since` is set (F1)
  - observed approval waits, worded so the bias is visible: `observed approval waits here: median 18h (n=6; waits shorter than your run interval aren't seen)` (review F4). Never phrased as "usually".
- **Writing the file.** `render.rs` writes to `out.tmp`, then renames it over `out`, so a crash never leaves half a report.
- **Visual design isn't settled here.** It belongs to the pipeline `ui` stage. This section fixes the content, order and safety rules only.

### 7.9 `doctor`

Prints one line per check and exits 0 if all pass, otherwise 2:
```
token     ok   from gh (scopes: repo, read:org)
login     ok   piyush15102003
rate      ok   4,983 / 5,000 points, resets 14:20
cache     ok   C:\Users\…\contrib-baton\cache.db (schema v1, 12 runs)
runs           #12 2026-12-24 09:01 complete 17 pts · #11 … (last 5)
```
**Scope rules:**
- No `repo` scope on a classic token → **warn**: "private repos are skipped (missing scope: repo)".
- No `X-OAuth-Scopes` header at all (fine-grained or Actions token) → `scopes: not reported by this token type`.

## 8. Authorization

There are no user roles; it's a single-user local tool. What the token can see decides coverage:

| Token | Sees | Notes |
|---|---|---|
| Classic PAT, no scopes | public PRs | enough for most contributors |
| Classic PAT, `repo` | public and private PRs | |
| Fine-grained PAT | the repos it's granted | needs Pull requests: read, Metadata: read and Checks: read. Verify in Phase 0 (§13 A7). |
| Actions `GITHUB_TOKEN` | public PRs found by search | needs `github.login` in config (S-63) |

## 9. Errors & Exit Codes

| Situation | Behaviour | Exit |
|---|---|---|
| All sections complete | report written | 0 |
| Any section incomplete (rate limit, network, GraphQL error) | report written with banners | 1 |
| Network completely down | report written, every section incomplete | 1 |
| No token found | message from §7.7, no report | 2 |
| Token rejected (401) | `GitHub rejected the token (401). Check it hasn't expired.` | 2 |
| Login unresolvable (Actions token, no config) | `Set github.login in config.toml or pass --login.` | 2 |
| Invalid `config.toml` | path, line, column | 2 |
| Report file not writable | path and OS error | 2 |
| Cache corrupt or newer | recovered, warning in report and stderr | unaffected |
| `doctor` with any failing check | failing lines marked | 2 |

## 10. Cross-Cutting Compliance

| Concern | How this feature satisfies it |
|---|---|
| Read-only (S-05) | one private POST site to `/graphql`; documents are queries only; tests in §12 |
| No LLM (S-06) | `tests/readonly.rs` fails if `Cargo.lock` contains a known LLM SDK crate (list in the test); `.github/pull_request_template.md` asks contributors to confirm (F9) |
| No telemetry (S-07) | the only network host is the configured GraphQL endpoint (plus the S-46 REST fallback on the same host) |
| Token secrecy (S-39) | `Token` newtype; sensitive header; redaction tests |
| Local data (S-42) | report and cache written only to the paths in §6.3; nothing uploaded |
| Logging | `--verbose`: run id, pages fetched, cost per page, total cost, duration. **Never** PR titles at `info`, to keep logs small and private. |
| Budget (S-03) | per-run cost stored in `runs.graphql_cost`; shown by `doctor` and in the report footer |

## 11. Edge Cases & Failure Modes

| Case | Behaviour |
|---|---|
| User has 0 open PRs | both sections show the empty state, exit 0 |
| > 1,000 open PRs | the first 1,000 are processed; warning shown (GitHub search cap) |
| PR with > 50 review threads | count shown as "50+"; classification uses the first 50 |
| A PR missing from search because of index lag (minutes) | appears on the next run; accepted, since runs are daily |
| `mergeable` is `UNKNOWN` (not yet computed) | treated as "no conflict"; GitHub computes it on the next view |
| Clock skew makes `since` later than `now` | waiting clamped to 0 |
| Two runs at once | WAL + `busy_timeout=5000`; on lock timeout the second run uses an in-memory store and warns |
| `gh` not installed | step 3 of token resolution is skipped silently |
| GraphQL returns `data` and `errors` | affected PRs become `Unknown { missing }`; everything else classifies normally |
| Suite approved and re-run before we saw it | the pending row is never created, so there's no sample. **Consequence:** samples are biased toward waits longer than the gap between runs, so the median overstates typical waits. The report wording says so (§7.8). Unbiased sampling via REST `run_started_at − created_at` is an option for later (A10). |
| Rebase or force-push | `committed_date` moves, which correctly resets "my last activity" |

## 12. Test Plan

**Unit: `turns::classify`** (`tests/turns_cases.rs`, table-driven, 20 cases; S-52 needs ≥ 15)
1. partial data → Unknown
2. conflicting → YourTurn(Conflict), `since_exact` false
3. failing CI → YourTurn(CiFailing)
4. failing CI on a bot-owned suite (e.g. codecov) still → CiFailing
5. changes requested after my last push → YourTurn(ChangesRequested)
6. changes requested, then I pushed → TheirTurn(ReReview)
7. unresolved thread, last comment by reviewer → YourTurn(UnresolvedThreads 1)
8. unresolved thread, last comment by me → not your turn
9. unresolved thread, last comment by a bot → not your turn
10. reviewer commented after my push → YourTurn(NewComment)
11. a bot commented after my push → not your turn
12. draft with no blockers → YourTurn(Draft)
13. draft **with** changes requested → ChangesRequested (beats Draft)
14. action_required suite → TheirTurn(CiApproval), since = suite created
15. action_required **and** conflicting → YourTurn(Conflict), and the row's `ci_limbo_since` is still set (F1)
16. approved → TheirTurn(AwaitingMerge)
17. no reviews → TheirTurn(AwaitingReview), since = max(last push, created)
18. `mergeable` UNKNOWN with nothing else → AwaitingReview (not Unknown, not Conflict)
19. CHANGES_REQUESTED followed by 25 COMMENTED reviews from others → still YourTurn(ChangesRequested) via `opinionated` (F6)
20. last 10 comments all from bots → Unknown { "comment window full of bots" } (F6)

**Unit: `store`** (S-49)
- fresh file → `user_version` 1, all three tables exist
- an older version is migrated forward in one transaction
- a newer `user_version` → `.bak` created, fresh DB, `recovery` set
- a garbage-bytes file → `.bak`, fresh DB
- a read-only directory → in-memory fallback, `recovery` set
- `approval_median`: 4 samples → None; 5 samples → correct median

**Integration: `github` with wiremock**
- 3-page search → all PRs, deduplicated; budget updated from each `rateLimit`
- budget below estimate → `BudgetExhausted`, sections incomplete, exit 1
- 401 → exit 2, no report file
- GraphQL `RATE_LIMITED` → banner text includes the reset time
- `data` + `errors` → only the affected PR is Unknown
- 503 then 200 → succeeds after one retry

**Read-only guarantee** (`tests/readonly.rs`, S-55, S-66)
- every file in `crates/core/graphql/` parses as an operation of type `query`
- a source scan of `crates/` finds `reqwest` method calls only in `github/client.rs`
- the scan finds no `.put(`, `.patch(` or `.delete(`, and exactly one `.post(`

**Secrets** (S-39)
- `format!("{:?}", token)` contains no token characters
- a full wiremock run with `--verbose` to a captured stderr contains no token
- the rendered report and the `cache.db` bytes contain no token

**Report** (`report_snapshot.rs`, insta)
- snapshots: empty state, mixed rows, incomplete banner, Unknown rows
- a PR titled `<script>alert(1)</script>` renders escaped (S-41)
- no `http`/`https` in `src=` or `href=` attributes except PR links; no `<link>` or `<script src>` (offline, S-57)

**CLI exit codes** (`exit_codes.rs`, assert_cmd): one test per row of §9.

**Performance** (S-02): wiremock with 3 pages (130 PRs) at 5 s latency each → the run completes in < 60 s and fetches each page exactly once. Phase 1 DoD also records the live run time (F11).

**Review-fix tests**
- rate limit on page 3 of 3 → the 100 PRs from pages 1–2 render, banner reads `fetched 100 of 143` (F2)
- PR with an unresolved thread **and** an ACTION_REQUIRED suite → YourTurn row with the CI-approval badge; a pending sample is recorded (F1)
- classic token without `repo` → report warning present; with `repo` → absent (F5)
- `FatalError::Auth` after `begin_run` → that `runs` row is `failed` (F8)
- `templates/` contains no `|safe` (F10); `Cargo.lock` has no LLM SDK crates (F9)

**Live check, manual, once in Phase 1** (S-46, S-53)
1. Run `--verbose` against your real account while DataFusion #27837 (or any PR) is waiting for workflow approval.
2. Confirm it's classified `CiApproval`.
3. Save the scrubbed response as `fixtures/action_required.json` and add a case that asserts on it.
4. If it isn't classified that way, answer §13 Q1 before closing Phase 1.

## 13. Assumptions & Open Questions

### Assumptions
| # | Assumption | Why | Cost to change |
|---|---|---|---|
| A1 | `rust-toolchain.toml` pins 1.96 | The same compiler for CI and contributors; matches the local toolchain | Low |
| A2 | `chrono` for time | Most common; `graphql_client` and `serde` support it | Low before Phase 2 |
| A3 | `GH_TOKEN` is also accepted, after `GITHUB_TOKEN` | Same convention as the `gh` CLI | Low |
| A4 | Default output is `./report.html` | The HLD names it `report.html` | Low |
| A5 | Bots are ignored as reviewers and commenters, but their CI counts | Bot comments (coverage, labels) aren't a request to the user; bot CI failures are | Low, one predicate |
| A6 | `latency_samples` gains `subject_id` and nullable `hours` | Approval waits need a pending row keyed by check suite; the HLD table had no key | Medium once data exists, but the cache is disposable |
| A7 | Fine-grained PATs need Pull requests, Metadata and Checks read | From GitHub's permission docs; unverified | Low, docs only |
| A8 | No pruning of `seen_items` | Growth is a few KB per year | Low |
| A9 | "Question addressed to you" = someone else spoke after you did | Text analysis is out of scope (no NLP or LLM) | Medium, a rule change |
| A10 | Approval waits come only from suites a run observed (biased toward long waits); wording discloses it | Avoids a second (REST) data source in Phase 1 (review F4) | Low: REST `actions/runs` sampling can replace it later |
| A11 | Issue turns deferred to P1 R10 rather than dropped from PRD Goal 1 | Keeps the goal honest without growing v1 (review F7) | Low |

### Open questions
| # | Question | Decider | Blocks |
|---|---|---|---|
| Q1 | If GraphQL doesn't expose `ACTION_REQUIRED` on check suites, do we add the REST GET fallback, or accept that limbo PRs show as AwaitingReview? | maintainer, after the live check | closing Phase 1 (R2) |

**Q1 answered 2026-12-23: GraphQL does expose it.** `checkSuites.nodes[].conclusion` returned `ACTION_REQUIRED` for all 8 workflow suites on apache/datafusion#27837 (fixture `crates/core/tests/fixtures/action_required.json`). No REST fallback is needed; S-46's risk did not materialise.

### Deviations found while building Phase 1
- **Rule 4 needed the `last_at > my_last_activity` test** (found by the live check). Without it, DataFusion #27837 showed as *your turn* for 4 threads the reviewer opened *before* the author pushed a fix, because reviewers often never click Resolve. Rules 3 and 5 already compared against my activity; rule 4 now agrees with them. Cases 21-23 in `turns_cases.rs` pin it.
- `classify` dropped the `now` parameter; `UnresolvedThreads` gained `truncated` (to print `50+`); `approval_median` returns `ObservedWait` so the report can show `n`.
- `checkSuites` also requests `totalCount`, so more suites than fetched marks the PR partial.
- `record_seen` counts an item as `New` only if an earlier run was `complete` or `partial`.
- A `CHANGES_REQUESTED` review with no `submitted_at` (pending) is ignored by both rule 3 and rule 9 (found by an extra test).

## 14. Definition of Done

**Phase 0**
- `cargo build` and `cargo test` pass on Linux and Windows in CI. `fmt` and `clippy -D warnings` are clean.
- `LICENSE-MIT` and `LICENSE-APACHE` exist; `Cargo.toml` says `MIT OR Apache-2.0`.
- `store` tests from §12 pass, including both `.bak` paths and the in-memory fallback.
- `contrib-baton doctor` passes on the maintainer's machine.
- A clean build time (target < 5 min) and an incremental build time (target < 30 s) are recorded in `docs/dev.md`.

**Phase 1**
- All 20 `turns` cases and the review-fix tests pass. The read-only, secrets, report and exit-code tests pass.
- The live check is done and recorded as a fixture; §13 Q1 is answered.
- `contrib-baton` on the maintainer's account produces a report that matches a manual check of every open PR: no YOUR_TURN item missed, and none older than 72 h left unmarked.
- One run costs < 100 GraphQL points (logged).
- Every §1 row is Covered or Deferred with an owner. S-67 is confirmed or corrected with the measured cost.
- HLD §8 boxes for Phase 0 and Phase 1 are ticked.

**Build order:** one PR per step, each with its own tests first (S-44):
1. workspace, CI and licenses
2. `store`
3. `Token`, `Client` and `Viewer`, then `doctor` (closes Phase 0)
4. `model` and `turns` (pure, no async)
5. the `SearchOpenPrs` conversion
6. `run` and the report
7. approval samples
8. the live check (closes Phase 1)
