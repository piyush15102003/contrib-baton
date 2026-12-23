# contrib-baton: problem list (draft v1, 2026-12-23)

Problems a contributor with years of experience at large projects (Apache, CNCF, Linux Foundation, company-backed OSS) actually hits.
Each problem has its evidence, and the tool's answer to it. Every tool answer must also follow the non-negotiables at the bottom.

## A. Choosing what to work on
1. **Labels can't be trusted.** "good first issue" is often stale, already fixed, or harder than it looks. Some active issues have no label at all.
   → Score issues by real signals: last maintainer activity, linked PRs or branches, assignee, "I'll take this" comments, closed duplicates.
2. **The claim race.** Good issues get claimed within hours. A two-day delay is often enough to lose one.
   → An issue-age clock plus an alert for new issues that match your stack. It shows "posted 3h ago, unclaimed". It never auto-claims.
3. **Dead claims block issues.** Someone said "I'll take it" 4 months ago and did nothing.
   → Detect stale claims (claimed, then no PR after N days) and suggest a polite "is this still in progress?" comment. You write and post it yourself.
4. **Repo health is invisible.** Will a PR even get reviewed here? Some repos merge 5% of outside PRs.
   → Repo health card: median time to first review, outside-PR merge rate, number of active maintainers, bus factor, last release.
5. **The project's hidden process.** Apache needs JIRA or a mailing list, ICLA, DCO sign-off, AI disclosure; CNCF needs DCO; some projects require an issue before a PR; Linux uses patches by email.
   → A "rules of the road" card for each repo, parsed from CONTRIBUTING, PR templates, CODEOWNERS, DCO/CLA bots, and labels like `needs-triage`.
6. **Hard to see who decides.** Who reviews this area? Who has merge rights?
   → Infer reviewers from CODEOWNERS plus who reviewed recent merged PRs in the same files.

## B. Following through (where most PRs die)
7. **"Whose turn is it?"** across 10+ PRs in 8 repos. GitHub notifications are noise.
   → A per-PR state machine: your turn (changes requested, CI red, a question asked) vs their turn, plus the time spent in each state.
8. **CI approval limbo.** First-time contributor workflows sit in `action_required` (DataFusion, clickhouse-java).
   → Detect it and show how long it has been stuck, with an etiquette-safe suggestion for when it's OK to ask.
9. **Pinging at the right time.** Ping too early and you're annoying; too late and the PR rots. Also: holidays, release freezes, maintainer time zones.
   → A nudge timer per repo, based on that repo's own median review latency. Flags release freezes and code-freeze labels.
10. **Rebase rot.** The PR conflicts after 2 weeks and nobody told you.
   → Alert on mergeable=CONFLICTING and on "behind main by N commits" when the repo requires the branch to be up to date.
11. **Flaky versus real CI failures.** Your CI turns red because of infrastructure (e.g. a package registry returning HTTP 429), not your code.
   → Compare the failing job with the same job on main. If it also fails there, label it "likely not your fault".
12. **Lost context when you come back.** "What did the reviewer ask, and did I do it?"
   → A per-PR checklist of unresolved review threads, from the GraphQL `reviewThreads.isResolved` field.

## C. Reputation and career
13. **Contributions aren't visible as a story.** A green-squares graph says nothing to a hiring manager.
   → A track-record page: merged PRs grouped by project and area (e.g. "query planner, protobuf"), lines of review discussion, maintainers worked with. Exportable as a resume line and a share card.
14. **No feedback loop.** Why were my PRs closed? Was it scope, slow follow-up, or the wrong process?
   → A personal retrospective: close reasons, time to respond to review, median rounds to merge.
15. **The path to trust.** Being a committer or maintainer comes from repeated contributions to one area, not 30 drive-by typo fixes.
   → A "depth" metric: concentration per repo and area, with a nudge like "3 merged in datafusion-proto; you're becoming a known name there".

## D. Staying current
16. **Tech-stack news is noise.** You need to know what changed in the projects you touch, not Hacker News.
   → Releases, merged RFCs/FLIPs/AIPs, breaking-change labels, and new good-first issues in your areas. It reads GitHub only, with no scraping of social media.

## E. The AI problem (the main differentiator)
17. **Projects ban or restrict AI, and agents ignore the rules.** Evidence:
   - Godot (June 2026) bans agent and vibe-coded PRs
   - Zig, NetBSD, Gentoo and QEMU ban AI
   - tldraw closed all outside PRs
   - LLVM requires a human in the loop
   - Apache requires disclosure
   - storybook says "PRs must be opened by a real person"
   - projects remove claim comments and PRs that break their AI policy
   - RepoComplianceBench (July 2026): agents almost never read CONTRIBUTING and never refused banned repos
   → **Policy classifier:** for each repo, give a level of BAN / RESTRICT (with specific rules) / DISCLOSE / PERMIT / UNKNOWN, quoting the exact line and linking to it.
     - BAN repos are hidden from recommendations by default.
     - DISCLOSE repos show the required disclosure text.
     - The policy is re-checked on every run because policies change.
   → Published as an open dataset (`policies.json`) that the community can correct with PRs. This could be the most shared part of the project.
18. **Contributors don't know whether they're compliant.**
   → Before you open a PR, a checklist covers DCO, CLA, the AI disclosure section, the linked issue, and the PR template. It shows warnings only and never acts.

## Non-negotiables (the tool's own anti-slop rules)
- **Read-only.** The tool never posts, comments, claims, opens PRs, or pushes. Every suggested message is for the human to edit and send.
- **Core works with no LLM.** Plain rules and GitHub data. An optional AI summary layer is off by default and never touches repos with BAN or RESTRICT policies.
- **Respects maintainers.** Rate-limited, cached, no mass notifications. Claim alerts favor quality over volume (max N suggestions per day).
- **Transparent scoring.** Every score shows its inputs. No black-box "AI picks".
- **Privacy.** Token stays local. No telemetry.

## Open questions
- Should we publish the policy dataset as its own repo for community upkeep?
- v1 scope: B (follow-through) + A1–A4 + E17? This is the smallest set that's clearly better than existing tools.
