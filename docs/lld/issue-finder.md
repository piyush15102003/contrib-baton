# LLD: Issue finder + score + release prep (Phase 3, v0.3)

Covers HLD Phase 3: R3 `issues` (collection + exclusion filters), R4 `score` (with the input
breakdown shown), the **Claim now** report section, the cargo-dist release workflow and the
weekly live-schema CI job. Phase 0/1 design is in `turn-tracker.md`, Phase 2 in
`policy-stack.md`. Section 9 records what was measured after the build.

## 1. What it does

Find open issues the user could pick up **now**, drop the ones somebody else already has, and
rank the rest with a score whose five inputs are printed next to it.

```
candidates (2 sources) -> exclude (assignee, linked open PR, locked, opened by a bot, agent label,
                          claim < 30 days, BAN repo; label search also needs a licence)
                       -> score (5 terms, 0..1 each, weights from config) -> top N in "Claim now"
```

## 2. Traceability (PRD R3/R4, HLD §4 `issues`/`score`, §8 Phase 3)

| Spec | Source | Where | Status |
|------|--------|-------|--------|
| Candidates from repos with the user's merged PRs | HLD §4 issues (a) | D1, `issues_stage::collect` | Covered |
| Candidates from a `good first issue` / `help wanted` search per top stack language | HLD §4 issues (b) | D2 | Covered |
| Exclude: has an assignee | HLD §4, PRD R3 | `issues::exclusion` + `no:assignee` in the search | Covered (checked twice: search and data) |
| Exclude: linked open PR (cross-reference or connected events) | HLD §4 | D4 | Covered |
| Exclude: claim comment < 30 days old | HLD §4 | D5 | Covered |
| Claim phrases live in `rules.toml` | HLD §4 | `[[claim]]`, D5 | Covered |
| BAN repos hidden from recommendations by default | PRD R5, Goal 3 | D6, `[issues] show_banned` | Covered |
| 100% of recommendations carry a policy level | PRD Goal 3 | D6 | Covered (unverified repos say so) |
| score = weighted sum of task_fit, maintainer_activity, review_speed, outside_merge_rate, freshness | HLD §4 score | D7 (amended v0.3.1, §10) | Covered |
| Each term 0–1, weights from config, every term stored next to the total | HLD §4 score | `score::Breakdown`, `[score]` | Covered |
| Missing data is shown as missing, never invented | Phase brief | D8 | Covered |
| Report section "Claim now" between Their turn and Repo policies | HLD §4 use cases | template | Covered |
| Full run < 60 s, < 100 GraphQL points for ≤ 30 watched repos | HLD Goals | D9, §9 | Measured, see §9 |
| cargo-dist release workflow on tags; dry run on PRs touching release config | HLD §7 risk table, §8 | `.github/workflows/release.yml`, `dist-workspace.toml` | Written; **unverified** until pushed |
| Weekly live-schema CI job, opens an issue on failure | HLD §7 risk table | `.github/workflows/live-schema.yml` | Written; **unverified** until pushed |
| Public v0.3.0 release, README quick start < 2 min | HLD §8 usable-after | README, §9 | Quick start timed; release **not done** (needs push + tag, user's call) |
| Median age at first sight < 24h; ≥ 30% still unclaimed 48h later | HLD Goals | — | **Deferred**: needs weeks of runs to measure; `seen_items` already records first sight for issues |

## 3. Decisions the HLD leaves open

| # | Decision | Why |
|---|----------|-----|
| D1 | **Source (a)**: the repos of the user's merged PRs (from `StackInputs`, already fetched), the 10 with the most merged PRs. One search per batch of repos that fits GitHub's 256-character query limit: `is:issue is:open no:assignee archived:false repo:A repo:B … sort:created-desc`, 25 results each. **No label filter**: someone with merged PRs in a repo can take any issue there. | Reuses data already paid for. A label filter would hide most real work in repos the user already knows. |
| D2 | **Source (b)**: for each of the top 3 inferred (or configured) languages, `is:issue is:open no:assignee archived:false label:"good first issue","help wanted" language:L -user:LOGIN created:>=NOW-14d sort:created-desc`, 25 results. | The comma form is GitHub's OR for labels. 14 days keeps "fresh" meaningful (goal: first sight < 24h old). `-user:` drops the user's own repos. |
| D3 | `StackInputs` is now fetched whenever a login is known, even if `[stack]` overrides both lists, because source (a) needs the merged-PR repos. Cost: ~1 point. | Phase 2 skipped it when the override was complete; that would silently empty source (a). |
| D4 | **Linked open PR** = any of: an open PR in `closedByPullRequestsReferences` (the "Development" sidebar), a `CONNECTED_EVENT` whose subject is an open PR, or a `CROSS_REFERENCED_EVENT` whose source is an open PR. Last 20 timeline events are read. | Cross-reference alone over-excludes (a PR that merely mentions the issue), but excluding a free issue only costs a missed recommendation, while recommending a taken one wastes the user's work. So the filter leans toward exclusion. |
| D5 | **Claims**: a comment matching any `[[claim]]` rule in `rules.toml`, by a non-bot, within 30 days, excludes the issue. The last 20 comments are read. Older claims don't exclude; the row says "stale claim by @x, 45d ago". A claim by the user themselves excludes too ("you already claimed this"). Claim rules use the same override mechanism as policy rules (same `id` replaces, new `id` adds, `disable` removes) and invalid patterns exit 2 naming file, line and rule. | Matches the HLD's 30-day window. Assignee and linked-PR checks remain the primary filters; claim text is secondary (HLD risk table). |
| D6 | **Policy for candidate repos** reuses the Phase 2 stage (`policy_stage::policies_for`) and its cache. Watched repos are not fetched twice. BAN repos are dropped unless `[issues] show_banned = true`. A candidate whose policy could not be checked stays listed with "policy not checked". | PRD Goal 3: 0 BAN repos in the default list, 100% carry a level. Hiding unverified repos would hide the reason. |
| D7 | **Score terms** (each 0..1): see §5. Default weights (v0.3.1): task_fit 0.30, maintainer_activity 0.25, review_speed 0.20, outside_merge_rate 0.15, freshness 0.10. | v0.3.0 put freshness first (0.35), so every brand-new issue scored 97–100 and the other terms did nothing (§9). v0.3.1 reorders by the published evidence in §10: task type and maintainer involvement predict a newcomer's first PR being accepted; age is a tie-breaker. |
| D8 | **Missing term** (amended v0.3.1): shown as "no data" and counted as 0; the total is Σ value·w / Σ all weights, and the row says "2 of 5 signals unknown, counted as zero". | v0.3.0 averaged only the known terms, so a row with 2 of 4 inputs outranked one with 4 of 4 (§9 known limits). Counting unknown as 0 is pessimistic on purpose; inventing a neutral 0.5 would rank unknown repos above known-slow ones. |
| D9 | **Repo stats** for scoring: one aliased query per 20 candidate repos with `pushedAt` and the 20 most recently updated merged/closed PRs (`createdAt`, `mergedAt`, `closedAt`, `authorAssociation`). Cached in `repo_stats` (migration v3) for 24 h. | Real merge-rate and review-speed numbers per repo for ~5 points; the cache keeps repeated runs cheap. |
| D10 | **Caps, applied after exclusion**: at most 30 free candidates from merged-PR repos and 10 per language from the label search; stats for at most 30 repos (the freshest); 15 rows shown (`[issues] max`). | Keeps the run under the 100-point ceiling. *Changed after the live check:* a single newest-first cap of 60 let minutes-old issues from the global label search crowd out every issue from the user's own repos. |
| D11 | **Section status**: Claim now is incomplete if a candidate search or the candidate policy check stopped early. Missing stats do not make it incomplete; they show as "no data" on the row. | A stopped search means unseen candidates; a missing stat is visible on the row it affects. |
| D12 | `[issues] enabled = false` turns the stage off (no requests). | For users who only want turn tracking. |
| D13 | **Small repos**: label-search candidates from repos with fewer than `[issues] min_stars` (default 10) stars are skipped and counted as "small repo". Merged-PR repos are exempt. GitHub's issue search has no stars qualifier, so this runs on the fetched `stargazerCount`. | *Added after the live check:* the global label search surfaced tiny repos with floods of bot-written issues. Stars are a crude proxy, so the threshold is low and configurable. |

## 4. Data

`issues.rs` (pure): `IssueSnapshot` (repo, number, title, url, created/updated, author and
author association, assignee count, labels, last 20 comments with author, association, time
and body, linked-open-PR count, language, source), `exclusion(issue, me, claims, now) ->
Option<Exclusion>`, `find_claim`.

`score.rs` (pure): `Weights`, `RepoStats`, `Term { value: Option<f64>, detail }`,
`Breakdown { freshness, maintainer, review, outside, total, used }`, `score()`.

`store` migration **v3**: `repo_stats(repo PK, pushed_at, merged_hours JSON, outside_merged,
outside_closed, fetched_at)`.

## 5. Score terms, exactly

Times in hours unless noted; `0.5^(x/h)` is a half-life curve: 1 at x = 0, 0.5 at x = h.

| Term | Formula | Half-life | Data | No data when |
|------|---------|-----------|------|--------------|
| freshness | `0.5^(age_hours / 48)`, age = now − issue `createdAt` | 48 h | the issue | never |
| maintainer_activity | `0.5^(days / 14)`, days since the latest of: a maintainer comment on the issue, the issue being opened by a maintainer, the repo's last push | 14 days | issue comments (association OWNER/MEMBER/COLLABORATOR), repo `pushedAt` | no push time and no maintainer touch |
| review_speed | `0.5^(median_days / 7)`, median of `mergedAt − createdAt` over the repo's recently merged **outsider** PRs | 7 days | `repo_stats` | fewer than 3 merged outsider PRs in the sample |
| outside_merge_rate | `merged / (merged + closed_unmerged)` among PRs by outsiders (association CONTRIBUTOR, FIRST_TIME_CONTRIBUTOR, FIRST_TIMER, NONE) | – | `repo_stats` | fewer than 3 outsider PRs in the sample |

Review speed counts outsider PRs only (*changed after the live check*: owners self-merging
in minutes made one-person repos look like the fastest reviewers on GitHub).

`total = Σ wᵢ·termᵢ / Σ wᵢ` over the terms that have data. The sample is the 20 most recently
updated closed PRs, so a repo that merges in bursts can look faster than it is.

## 6. Config

```toml
[issues]
enabled = true        # false: no Claim now section, no requests
show_banned = false   # true: keep BAN repos in Claim now (still labelled BAN)
max = 15              # rows shown
min_stars = 10        # label-search candidates from smaller repos are skipped (D13)

[score]               # weights, each >= 0, at least one > 0; normalised by their sum
task_fit = 0.30
maintainer_activity = 0.25
review_speed = 0.20
outside_merge_rate = 0.15
freshness = 0.10
```

`rules.toml` gains `[[claim]]` entries: `id`, `label`, `pattern` (case-insensitive regex).

## 7. Release prep (local only)

- `dist-workspace.toml`: cargo-dist config for Windows/macOS/Linux, shell + PowerShell
  installers, GitHub releases. Release workflow `.github/workflows/release.yml` runs only on
  `v*` tags; a `plan` job also runs on PRs that touch release config (dry run, no upload).
- `.github/workflows/live-schema.yml`: weekly cron + manual trigger. Runs
  `cargo test -p contrib-baton-core --test live_schema -- --ignored` with the workflow's
  `GITHUB_TOKEN` (read-only `permissions: contents: read, issues: write`); on failure opens
  one issue via `gh issue create` **from the workflow**, never from contrib-baton itself. The
  tool stays read-only; only the CI job writes, and only on its own repo.
- Workspace version 0.3.0. **No tag, no release, no push** (user's decision).

## 8. Test plan

- Unit: claim matching (each bundled phrase, bots ignored, 30-day boundary, self-claim),
  linked-PR detection (each of the 3 signals, closed PRs ignored), score terms (half-life
  values, missing data, weight normalisation, zero weights rejected), search-string builder
  (256-char batches, validated repo names only).
- Rules: `[[claim]]` load, override, disable, invalid regex names the line.
- Store: migration v3 from v2, stats cache hit/expiry.
- Stage (wiremock): candidates from both sources deduplicated; each exclusion; BAN hidden and
  shown with `show_banned`; unverified policy kept and labelled; stats cache second run makes
  no stats request; a rate limit on the search marks the section incomplete and keeps rows;
  `enabled = false` makes no issue requests.
- Render: Claim now snapshot (rows with breakdown, empty state, incomplete banner, "no data"
  terms), escaping, https-only links.
- Exit codes: Claim now incomplete → 1.
- Read-only guards keep passing: one `.post(` site; the new `.graphql` document is a query;
  the dynamic stats query passes `check_read_only` and carries names as variables.
- Live check (manual): cost, time, top recommendations spot-checked by eye on GitHub.

## 9. Measured after the build (2026-12-24, Windows 11, user's real account, read-only)

**Tests:** 356 pass, 1 ignored (`live_schema`, network). fmt and clippy `-D warnings` are clean.
The read-only guards pass with exactly one `.post(` site, and the new `RepoStats` builder is
checked by `check_read_only`.

**Budget** (HLD goal: < 100 points, < 60 s for ≤ 30 watched repos):

| Run | Watched repos | Points | Time |
|-----|---------------|--------|------|
| Quick start, release build, clean home | 10 (from open PRs) | 42 | 39.2 s |
| Debug build, clean home | 10 | 39 | 29.8 s |
| Same, second run (caches warm) | 10 | 36 | 19.0 s |
| Clean home + 30 `[watch]` repos | 38 | 44 | 52.7 s |
| Same, second run | 38 | 37 | 23.9 s |

Both limits are met. Time is the tight one: in the 38-repo cold run the Phase 2 watched-policy
stage took 34 s of the 52.7 s, Claim now about 14 s (4 searches 6.7 s, candidate policies
4.2 s, stats 1.4 s), and open PRs 3.5 s. Most of the points are the open-PR search (about 28).
Wall time depends on GitHub's latency, so it should be re-measured from CI.

**Live check findings that changed the design:** D10 (per-source caps), D13 (small repos) and
outsider-only review speed. In the first run all 15 rows came from the global label search
and the user's own merged-PR repos were crowded out.

**Spot checks** (GitHub REST, independent of the tool's GraphQL): tursodatabase/turso#14254,
esploro-group/regulus#345 and godot-mobile-plugins/godot-connection-state#18 were all open,
with no assignee, no comments and no open linked PR. turso#14254 is cross-referenced only
by a *closed* PR, which is correctly not treated as a link.

**Known limitations:**
- ~~The total saturates for brand-new issues~~ and ~~a row with 2 of 4 inputs can outrank one
  with 4 of 4~~: both fixed in v0.3.1 (D7, D8, §10).
- Busy repos often show "no data" for both repo terms, because their 20 most recently updated
  closed PRs are all by members (turso: 0 outsider PRs in the sample).
- AI agents that commit as ordinary users count as outsiders, which can flatter a repo's
  review speed and merge rate.
- The PRD goals "first sight < 24 h" and "≥ 30% unclaimed after 48 h" need weeks of runs.
  `seen_items` now records issues (kind `issue`), so they can be measured later.

## 10. v0.3.1: score and filters re-grounded in published research (2026-12-24)

The v0.3.0 report ranked bot-opened tasks and agent-only issues at the top with 97–100. These
changes replace guesses with what the literature measured.

| Change | Evidence |
|---|---|
| New term `task_fit` from labels: starter 1.0, bug 0.8, docs 0.6, help wanted 0.5, unlabelled 0.4, feature 0.3 (`TaskKind::from_labels`, whole-word label match) | Turzo et al., TSE 2025, arXiv:2407.04159 (1,155 GitHub projects): a good-first-issue label gave 5.57× higher odds of a newcomer's first patch being accepted; bug fixes helped in 7 of 8 datasets; new features lowered the odds on GitHub. |
| `maintainer_activity` now means a project member on *this issue* (opened it or replied); a recent push alone earns at most half (`PUSH_ONLY_CAP = 0.5`) | Tan et al. 2023, arXiv:2302.05058 (48,402 GFIs): expert participation raised resolution success by 71%. Hao et al. 2026, arXiv:2603.27136: member participation is linked to newcomer retention. |
| Freshness weight 0.35 → 0.10, 7-day half-life | GitHub's good-first-issues ranking (2020 engineering blog) uses label confidence first, with only "a penalty on issue age". |
| Exclude issues opened by a bot (`OpenedByBot`) | Yang, Dou, Tan 2026, arXiv:2612.19582: bot-created GFIs were closed NOT_PLANNED 65.8% of the time and 98.8% never got a linked PR (24.4% / 74.8% for others). |
| Exclude issues labelled for AI agents (`ForAgents`; `AGENT_WORDS` whole-word match: agent, copilot, codex, claude, devin, autofix, …) | Same paper: tasks pre-assigned to coding agents crowd out newcomers. Live run: the top two rows carried `level: agent-100`. |
| Label-search candidates need a licence (`licenseInfo.spdxId`); repos the user already merged into are exempt | goodfirstissue.dev's admission rules require a valid licence (plus README, CONTRIBUTING, ≥10 contributors). |

Personalisation by task type, language and domain follows Xiao et al. 2023 (PFIRec,
arXiv:2308.09038); `task_fit` is a label-only first step, not their model.

**Still not handled:** issues not written in English, hacktoberfest farm issues (high volume,
low review), and labels like `level: 20$-chat` that the agent word list does not cover.

