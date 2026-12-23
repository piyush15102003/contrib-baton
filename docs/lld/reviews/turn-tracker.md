# LLD Review: turn-tracker (Phase 0 + 1)

**Reviewed:** [docs/lld/turn-tracker.md](../turn-tracker.md) at commit c7a1a64
**Against:** [HLD](../../hlds/contrib-baton.md), [PRD](../../PRD.md), project memory
**Date:** 2026-12-23
**Independence caveat:** the same session that wrote the LLD did this review. The spec inventory was rebuilt from the PRD and HLD before re-reading the LLD's §1, but a fresh-context reviewer would be more independent.

**Resolution:** all findings applied (F1–F11) to the LLD on 2026-12-23; F3 also corrected in the HLD, F7 annotated in the PRD. Choices made while applying: F4 = honest wording (assumption A10), F7 = defer issue turns to P1 R10 (assumption A11).

## Verdict

**Fix before build.** The two high-severity findings (F1, F2) would make Phase 1 violate R2 and the HLD's partial-report rule. Both are design fixes that take minutes now and a refactor later. Everything else can be fixed in the same pass. No overbuilding against non-goals was found. No cross-document conflicts were found among LLDs (this is the only one). No business-logic conflicts were found with recorded project memory.

## Findings

| # | Severity | Category | Where | Finding |
|---|---|---|---|---|
| F1 | High | misclaimed-coverage | §7.1 rule 7 (L373), §7.6 (L501), §12 case 15 (L641) | **CI limbo is hidden whenever any your-turn rule also matches.** R2 says `action_required` runs "are reported with age". But `CiApproval` is rule 7 of a first-match table, so a PR with an unresolved thread *and* a blocked workflow shows only "unresolved threads"; case 15 asserts exactly that. Approval samples are also recorded only `for each pr with TheirTurn(CiApproval)`, so those PRs never feed the R2 median. §1 marks S-53 and S-56 Covered. **Fix:** make CI limbo a per-row attribute (`ci_limbo_since: Option<DateTime>`), shown regardless of turn, and record pending suites for every head suite with `ACTION_REQUIRED`. |
| F2 | High | dropped-spec | §7.6 (L497), §7.8 (L542) | **A partial fetch throws away the pages it already has, and the banner doesn't say what was skipped.** On any non-fatal error the pseudocode sets `prs = []`, so a rate limit hit on page 3 discards pages 1–2. The HLD says "every section that finished renders", and the PRD edge-case story requires a partial report "with what was skipped". The banner text (`Incomplete: rate limited, resets 14:20`) has no count. **Fix:** `open_prs` returns `(Vec<PrSnapshot>, Option<GithubError>)`; render the rows fetched; banner `Incomplete: fetched 100 of 143 PRs — rate limited, resets 14:20`. |
| F3 | Medium | misclaimed-coverage | §1 S-03 (L19), S-67 (L83), §6.2 (L301); propagated to HLD L117 | **The cost estimate for 30 PRs is wrong.** GitHub computes cost from the requested `first`/`last` limits, not from how many nodes come back. A page with `first: 50` costs ~28 points whether it returns 30 PRs or 50. A run is ~28 + 1 (Viewer) + 1 (SuiteStarts) ≈ 30 points, not 17. The < 100 goal still holds, but the HLD now repeats the wrong figure. **Fix:** state "~28 points per page regardless of result count"; correct HLD L117. |
| F4 | Medium | misclaimed-coverage | §7.6 sampling, §11 last row, §7.8 (L552) | **The approval-time median is biased toward long waits.** A sample exists only if a run happens to see the suite in `ACTION_REQUIRED`. With daily runs, approvals faster than the gap between runs are never sampled. §11 mentions missed samples but not the bias, and the report text "approvals here usually take 18h" presents a skewed number as typical. **Fix:** either word it as "observed waits: median 18h (n=6, only waits ≥ your run interval are seen)", or sample from REST workflow runs (`run_started_at − created_at`) for the repo. Decide which. |
| F5 | Medium | dropped-spec | §2 Goals vs §7.9 (L567) | **A token missing the `repo` scope silently drops private PRs from `run`.** Only `doctor` warns. A user who never runs `doctor` gets a report that omits private PRs without saying so, against Goal 1 ("0 unreported") and the PRD story "token lacks scopes → exact scope missing". **Fix:** `run` copies the same scope check into `ReportModel.warnings` (once per run, classic tokens only). |
| F6 | Medium | dropped-spec | §6.2 (L289, L292), §7.1, §11 | **Truncated reviews and comments are not disclosed, so they cause silent guesses.** `reviews(last: 20)` and `comments(last: 10)` can miss an older reviewer's CHANGES_REQUESTED or a comment, and rules 3, 5 and 9 then classify on partial data. That breaks "never guessed" (R1). Thread truncation is disclosed (§11); these aren't. **Fix:** use `latestOpinionatedReviews(first: 20)` (latest review per reviewer) for rules 3 and 9, and `reviewDecision` as a cross-check. Note the comment window in §11. |
| F7 | Medium | silent-contradiction | §1 out-of-scope note (L85) | **PRD Goal 1 includes issues, but the LLD says nothing requires them.** The LLD says "Not in any requirement: tracking issues the user has claimed". But PRD Goal 1 reads "Every open **PR/issue** where the contributor owes a response". The HLD narrowed this to PRs without saying so, and the LLD repeats the narrowing as fact. **Fix:** either amend PRD Goal 1 to "PR" for v1, or record a Deferred row with an owner (P1 R10 stale claims is the natural home). |
| F8 | Low | misclaimed-coverage | §7.6 (L493, L498, L509), §5 `runs.status` | **The `failed` run status is never written.** Fatal paths return before `finish_run`, so those rows stay `running` forever, and `doctor`'s last-5 list will show phantom running runs. HLD's data model lists `failed`. **Fix:** finish the run as `failed` on every `FatalError` path (a drop guard works). |
| F9 | Low | misclaimed-coverage | §10 (L601) | **S-06 is enforced by a checklist that doesn't exist.** The text says "reviewed in the PR template checklist", but §3's file tree has no `.github/pull_request_template.md`. **Fix:** add the file to §3, or replace it with a test that checks `Cargo.lock` has no known LLM SDK crates. |
| F10 | Low | slop | §7.8 (L533) | "A review rule and an XSS test enforce it." The "review rule" isn't defined anywhere. **Fix:** a test that fails if `templates/` contains `\|safe`. |
| F11 | Low | slop | §12 (L679) | **This performance test can't fail.** "wiremock with 30 PRs at 200 ms simulated latency per page → the run completes in < 5 s." 30 PRs is one page, so the test measures nothing about the 60 s goal. **Fix:** 3 pages at a realistic ~5 s each, asserting < 60 s, plus the live timing in the Phase 1 DoD. |

## Checked and clean

- **Non-goals:**
  - no write paths
  - no LLM dependency
  - no telemetry
  - no second forge
  - no hosted parts
  - nothing built past §2 of the HLD
- **Disclosed divergences** (S-63 to S-67, A1–A9): honest. S-67's *direction* is right, though its number is wrong (F3).
- **Store recovery:** `.bak`, newer version, read-only fallback. They're well specified and each has a test.
- **Read-only restatement** (one POST site, queries only): consistent across §7.2, §10 and §12.

## Note outside the findings

Not in project memory, so not a finding: earlier sessions saw large Rust builds run out of memory on this Windows machine. `rusqlite` with `bundled` plus tokio and reqwest is far smaller than DataFusion, but the Phase 0 build-time measurement should also record peak memory.
