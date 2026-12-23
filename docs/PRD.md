# contrib-baton — PRD (v1)

Status: draft · 2026-12-23 · Owner: piyush15102003 · Source: [PROBLEMS.md](../PROBLEMS.md)

## Problem statement
Contributors juggling PRs and issues across many repos lose work to timing and invisible rules: claims lost to faster contributors within a day or two, PRs stuck in CI-approval limbo for days (DataFusion, clickhouse-java), and contributions removed by projects that ban AI-assisted work. Existing tools cover parts of this (see Prior art), but none tracks whose turn it is across a contributor's open PRs, classifies AI policies into enforceable levels, or guarantees read-only behaviour. Meanwhile maintainers are banning drive-by and AI-generated contributions (Godot, Zig, NetBSD, Gentoo, QEMU, tldraw, LLVM), and benchmarks show agents don't read contribution rules — so a tool that helps contributors must make them *more* respectful of maintainers, not less.

## Prior art
| Project | What it does | How contrib-baton differs |
|---|---|---|
| goodfirstissue.dev, up-for-grabs, CodeTriage | Curated or emailed issue lists by label/language | Personal: tracks your own PRs and ranks issues by winnability |
| GitHub notifications | Every event, unprioritised | Classifies each PR as your turn / their turn with time waiting |
| [lumpen-mya/contrib-radar](https://github.com/lumpen-mya/contrib-radar) | Per-repo check: outside-PR merge rate, time to merge, CLA/DCO, mentions of AI tools | We classify AI policy into BAN/RESTRICT/DISCLOSE/PERMIT with the quoted line, and track your PRs over time |
| [Bryandero98/contrib-radar](https://github.com/Bryandero98/contrib-radar) | Scores good-first-issue availability (assignee, competing PRs, maintainer comments) | Same idea for issue filtering; we add turn tracking, policy levels, and a read-only guarantee |
| [Zephyrex21/UpStream](https://github.com/Zephyrex21/github-contribution-radar) | Hosted web platform for discovery and contribution tracking | Local single binary, no account, no server, token never leaves the machine |

We'll learn from these and credit ideas we borrow.

## Goals
1. **No dropped turns.** Every open PR/issue where the contributor owes a response is shown within one run, with time waiting. Target: 0 "your turn" items older than 72h that the report didn't surface (measured on the author's own history). v1 measures this on PRs; issue turns arrive with R10.
2. **Win more claims.** Surface matching, unclaimed issues early. Target: median age of recommended issues at first sight < 24h; ≥ 30% of recommendations are still unclaimed 48h later.
3. **Zero policy violations.** Never recommend a repo whose CONTRIBUTING bans AI or outside PRs without flagging it. Target: 100% of recommendations carry a policy level; 0 BAN repos in the default list.
4. **Runs anywhere, free.** Works with a GitHub token only — no LLM, no server. Target: full report in < 60s for a user with ≤ 30 watched repos, within GitHub's rate limit.
5. **Adoption.** Target: 100 GitHub stars and 10 outside users reporting usage within 60 days of launch.

## Non-goals
- **No write actions on GitHub** (comment, claim, assign, PR, push). Why: the core trust promise; automated posting is exactly what maintainers are banning.
- **No AI-generated code, PRs, or comments in core.** Why: keeps the tool credible and usable in BAN repos; an optional AI layer is P2 and off by default.
- **No hosted SaaS / accounts / telemetry in v1.** Why: token privacy and zero cost; GitHub Action + Pages covers "one click".
- **No non-GitHub forges (GitLab, Gerrit, mailing-list patches) in v1.** Why: scope; design the data model so they can be added.
- **No social-media/news scraping.** Why: noise and fragile; v1 "news" = GitHub releases only (P1).

## v1 scope
- **In:** P0 requirements R1–R8 below (turn tracker, CI limbo, issue finder, winnability score, AI-policy classifier, stack inference, HTML report, read-only guarantee).
- **Out:** everything under P1/P2 and Non-goals. Any addition to v1 must remove something of equal size.
- **Launch bar:** v0.3 (all P0) + README quick start + 50-repo hand-labelled policy test set.

## User stories
**Active contributor (primary persona)**
- As a contributor with 10+ open PRs, I want one list of items where I owe a reply, so that no reviewer waits on me unnoticed.
- As a contributor, I want to know when a PR is stuck on maintainer CI approval and for how long, so that I ask at the right time instead of spamming.
- As a contributor, I want unclaimed issues in my stack ranked by how winnable they are, so that I spend time on work that can merge.
- As a contributor, I want to see a repo's AI/contribution policy before I invest, so that my work isn't deleted and I'm not banned.
- As a contributor, I want a record of my merged work grouped by project, so that I can show it in job applications.

**Newcomer**
- As a first-time contributor, I want the report to tell me each repo's process (DCO, CLA, issue-first, disclosure), so that my first PR isn't closed on a technicality.

**Edge cases**
- As a user with no open PRs, I get an empty "your turn" section with a clear message, not an error.
- As a user hitting the rate limit, I get a partial report marked "incomplete: rate limited" with what was skipped.
- As a user whose token lacks scopes, I get the exact scope missing.

## Requirements

### P0 — must have
| # | Requirement | Acceptance criteria |
|---|---|---|
| R1 | **Turn tracker** for authored open PRs | Given an open PR, then it's classified YOUR_TURN (changes requested, unresolved threads, failing CI on the user's commit, conflict, question addressed to the user) or THEIR_TURN (awaiting review, `action_required` CI, approved-awaiting-merge), with days in state. Unknown → shown as UNKNOWN, never guessed. |
| R2 | **CI-limbo detection** | `action_required` workflow runs on the head SHA are reported with age; repo's median time-to-approval shown when ≥ 5 samples. |
| R3 | **Issue finder** | Candidate issues from (a) repos user contributed to, (b) repos in user's languages with `good first issue`/`help wanted`. Excluded: assigned, linked open PR, claim comment < 30 days old. Each shows age and score inputs. |
| R4 | **Winnability score** | Transparent sum of: issue age, maintainer last activity, repo median time-to-first-review, outside-PR merge rate (90 days). Every input printed beside the score. |
| R5 | **AI-policy classifier** | For each repo: BAN / RESTRICT / DISCLOSE / PERMIT / UNKNOWN from CONTRIBUTING, PR template, AI_POLICY/CODE_OF_CONDUCT files, with quoted line + link. BAN repos hidden from recommendations by default. Cached ≤ 7 days. |
| R6 | **Stack inference** | Languages and areas derived from user's merged PRs (weighted) + owned repos; editable override in config. |
| R7 | **HTML report** | Single self-contained file; sections: Your turn, Their turn, Claim now, Repo policies. Works offline, light/dark, readable on mobile. |
| R8 | **Read-only, local token** | Only GET/GraphQL queries; token never written to report or logs; test asserts no mutating calls. |

### P1 — nice to have
- R9 Nudge timer: "polite ping OK" after max(7 days, repo median review latency × 2).
- R10 Stale-claim detector with a suggested (human-sent) check-in message.
- R11 Rules-of-the-road card: DCO/CLA bots, issue-first rule, PR template sections, required AI disclosure text.
- R12 Track-record page + share-card PNG.
- R13 GitHub Action + Pages template (daily run, one bookmark).
- R14 Releases of watched repos ("your stack news").
- R15 Unresolved-review-thread checklist per PR.

### P2 — future (design for, don't build)
- Community-maintained `policies.json` dataset as its own repo.
- Optional AI summary layer (off by default; never runs on BAN/RESTRICT repos).
- GitLab/Gerrit adapters; flaky-vs-real CI comparison against main; repo health card; reviewer inference from CODEOWNERS.

## Success metrics
**Leading (first 2 weeks after launch)**
- Report run success rate ≥ 95% across reported runs (GitHub issues as the signal; no telemetry).
- Time from downloading the prebuilt binary (or `cargo install contrib-baton`) to first report < 2 min for a new user (README walkthrough test).
- Policy classifier: ≥ 80% agreement with a hand-labelled set of 50 repos; UNKNOWN ≤ 30%.

**Lagging (60–90 days)**
- 100 stars, 10 outside users, ≥ 3 outside PRs (especially policy-dataset corrections).
- Maintainer dogfooding: ≥ 2 extra merged PRs/month vs. December 2026 baseline, from "Claim now" picks.

## Open questions
| Question | Owner | Blocking? |
|---|---|---|
| ~~Language~~ **Decided 2026-12-23: Rust.** Why: single static binary with no runtime for users to install; tokio + reqwest suit parallel API calls; compile-time checking for GraphQL queries and SQL-backed history. Cost accepted: fewer casual contributors than TypeScript; mitigated with prebuilt release binaries. | user | resolved |
| Name: keep `contrib-baton`? Check npm/GitHub availability. | user | Yes — before ship |
| How to detect "claim" comments reliably across languages ("I'll take this", "/assign", "can I work on this")? | engineering | No |
| Policy classifier: regex rules only, or rules + small labelled dataset? v1 = rules; measure against 50 labelled repos. | engineering | No |
| Licence: MIT vs Apache-2.0? | user | No |

## Timeline
- No hard deadline. Suggested phasing:
  - **Phase 1 (v0.1):** R1, R2, R7, R8 — the turn tracker. Useful to the maintainer immediately (dogfooding).
  - **Phase 2 (v0.2):** R5, R6 — policy classifier + stack inference.
  - **Phase 3 (v0.3):** R3, R4 — issue finder + score. Public launch after this.
  - **Phase 4:** P1 items, by demand.
- Dependency: GitHub GraphQL rate limit (5,000 points/hour) — caching designed in Phase 1.
