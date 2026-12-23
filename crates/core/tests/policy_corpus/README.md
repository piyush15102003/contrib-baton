# Policy corpus

Real contribution files (CONTRIBUTING, PR templates, AI-policy files, code of conduct) from
64 public GitHub repos, each with a human label, used to measure the policy classifier
(`policy_accuracy.rs`). PRD launch bar: >= 80% agreement on 50 repos, UNKNOWN <= 30%.

* `files/` + `labels.toml`: the 50-repo set. **The rules were tuned on this set.**
* `holdout/`: 14 more repos, fetched and labelled *after* the rules were frozen and *before*
  the classifier was run on them. This is the honest number.
* `sources.json`: where each file came from (URL, git blob OID, size).

## Numbers (read these before quoting any of them)

| Measurement | Result |
|---|---|
| First run on the 50 set, rules written before looking at results | 84% agreement (42/50), UNKNOWN 32% |
| After tuning the rules on the 50 set (and one label fix, below) | 96% agreement (48/50), UNKNOWN 30% |
| Hold-out, 14 repos, run once | 86% agreement (12/14) |

The 96% is a fit, not a forecast. The hold-out says 86%, but 14 repos is a tiny sample (one
miss moves it 7 points). The first-run 84% is the cleanest estimate for the 50 set, though
even that was not blind: I had read many of these files before drafting the rules.

## How the labels were made, and their weaknesses

* **One reader.** All 64 labels are one person's (Claude's) reading, against the rubric in
  `labels.toml`. They need a human second opinion; a maintainer should review at least the
  ambiguous ones (Godot, Deno, ClickHouse, Immich).
* **One label was changed after seeing results**: `ClickHouse/clickhouse-java` was `permit`,
  now `restrict`. I had read only the first paragraph; the file also says low-effort PRs will
  be closed. The tool was right and the label was wrong, but this is still a label edited
  after the fact.
* **The set has no PERMIT repo** (21 restrict, 15 unknown, 10 disclose, 3 ban, 0 permit now),
  so the `permit` rules are untested against real files.
* **Known miss: Godot** is labelled `ban`, classified `restrict`. That errs lenient (the
  dangerous direction). Its text bans agent-submitted PRs and says the human must write
  substantial code, which is also arguably restrict.
* **Files only.** The classifier sees CONTRIBUTING, PR templates, AI-policy files and the code
  of conduct in the repo root, `.github/` and `docs/`. Policies that live elsewhere (Gentoo's
  wiki, Servo's book, org-level `.github` repos, linked pages) are invisible: those repos
  come out UNKNOWN or whatever the PR template says. Gentoo is caught only because its PR
  template carries a "not made with AI" checkbox.
* The UNKNOWN share (30%) is a property of the real world, not just the classifier: 15 of 50
  repos say nothing about AI in these files.

## Attribution and licensing

Every file under `files/` and `holdout/files/` is the unmodified text of a public file from
another project, copyright its respective authors and distributed under that project's own
licence. They are **not** covered by contrib-baton's MIT/Apache-2.0 licence. They are
included only as test data for measuring the classifier. `sources.json` records the exact
origin of each file (repository, path, URL and git blob OID).

If you maintain one of these projects and want a file removed, open an issue and it will be
replaced with a link-and-excerpt version.

## Adding a case

Add the repo's files under `files/<owner>__<repo>/` (path separators become `__`), add a
`[[repo]]` to `labels.toml`, run `cargo test -p contrib-baton-core --test policy_accuracy --
--nocapture`. Do not change holdout labels or tune rules against `holdout/`; make a new
hold-out instead.
