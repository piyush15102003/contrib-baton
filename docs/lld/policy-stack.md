# LLD: Repo policy + stack (Phase 2, v0.2)

Covers HLD Phase 2: R5 `policy` + `rules.toml` + the blob-OID cache, R6 `stack`, and the Repo
policies report section. Written after the build, so it records what was done and where it
differs from the HLD. Phase 0/1 design is in `turn-tracker.md`.

## 1. What it does

For each **watched repo**, read its contribution files from GitHub, decide whether it has an AI
policy, and show one of five levels with the sentence that decided it:

| Level | Meaning |
|-------|---------|
| Ban | AI-generated contributions are prohibited, or the PR must attest none was used |
| Restrict | AI is allowed with a rule beyond disclosure (must understand it, no AI-written replies, no autonomous agents, misuse gets PRs closed) |
| Disclose | Only asks you to say AI was used |
| Permit | Explicitly welcome, no special rule |
| Unknown | The fetched files say nothing, or only link elsewhere |

**Silence is never Permit.** Unknown is the default; a level is only shown when a rule matched,
and every verdict quotes its sentence and links its file.

Also: a "Your stack" footer line (languages and areas, weighted), inferred from GitHub or
overridden in `config.toml`.

## 2. Decisions and deviations from the HLD

| # | Decision | Why |
|---|----------|-----|
| D1 | **Watched repos = repos of your open PRs, plus `[watch] repos` in config.** The HLD left "watched" undefined. | The open PRs are where a policy matters right now; `[watch]` covers repos you intend to contribute to. Starred/followed repos would cost points for no decision. |
| D2 | **Cache key is a fingerprint, not a single `blob_oid`.** Fingerprint = FNV-1a-64 over the rules fingerprint plus the sorted `path:oid` of every policy file. | A verdict depends on several files (CONTRIBUTING, PR template, AI_POLICY...) *and* on the rules. One OID cannot express either. Editing `rules.toml` must re-classify without a file change (tested). Migration v2 table `repo_policy` stores it. |
| D3 | **Two-phase fetch.** (a) one aliased query lists the tree entries (`name`, `type`, `oid`, `size`) of `HEAD:`, `HEAD:.github`, `HEAD:docs` for up to 20 repos; (b) file text is fetched by OID only for repos that missed the cache. | The listing gives the OIDs for free, so an unchanged repo costs no text transfer. Honest size of the win: a warm live run cost 31 points against 32 cold. The cache saves requests and bytes more than points. |
| D4 | **Policy queries are built at runtime, not typed.** `graphql_client` cannot express "N repos in one request" via aliases. | Owner, name and OID travel as GraphQL *variables*, never interpolated into the text (tested against the recorded request bodies). `check_read_only()` runs before every send and rejects anything not starting `query ` or containing `mutation`/`subscription`. Responses are parsed as `serde_json::Value`. There is still exactly one `.post(` site. |
| D5 | **Narrow vs broad AI term.** `{ai_core}` (AI, LLM, generative AI, ChatGPT...) is used by Ban rules; `{ai}` also covers agents and tool names. | "Autonomous agent contributions are not accepted" is a restriction on a method, not a ban on AI. Using the broad term for bans would turn a restriction on agents into a ban. |
| D6 | **Labelling rubric** (written before labelling, see `policy_corpus/README.md`): ban / restrict / disclose / permit / unknown as in section 1. | Without a fixed rubric the accuracy number is whatever the labeller felt that day. |
| D7 | **`policy_stage` lives outside the pure `policy` module.** | `policy` is pure (text in, verdict out, no I/O). `policy_stage` talks to GitHub and the store. Keeps the classifier testable without mocks. |
| D8 | **A stack failure is a warning, not an incomplete section.** | A missing stack footer never makes the turn report wrong. A policy failure *does* make its section incomplete, because a missing policy could be mistaken for a safe repo. |

## 3. Components

- `crates/core/rules.toml`: bundled rules (`[[policy]]` entries). Header comments explain the
  engine. Priority bands, validated at load: ban 80-99, restrict 60-79, disclose 40-59,
  permit 20-39, mention-only 1-9. Highest priority wins; ties go to the more specific file
  (ai_policy, then contributing, then PR template, then others).
- `policy/blocks.rs`: cuts markdown into blocks (heading, list item or paragraph), strips
  markup, joins wrapped lines, remembers the nearest heading. Skips code fences.
  `sentence_at()` picks the sentence that is quoted.
- `policy/rules.rs`: loads and validates rules. A rule fires when `pattern` matches the block;
  optional `also` must match block + heading; `scope = "heading"` limits to heading blocks.
  `{ai}` / `{ai_core}` expand from `[vars]`. Local override: same `id` replaces, new `id`
  appends, `disable = [...]` removes. Errors name origin, line and rule id.
- `policy/mod.rs`: `Level`, `Verdict`, `classify()`, `is_policy_file_name()`.
- `policy_stage.rs`: orchestration and cache (section 4).
- `github/dynamic.rs` + `Client::policy_trees` / `policy_blobs` / `post_dynamic`.
- `stack.rs` + `Client::stack_inputs` (typed query `stack_inputs.graphql`).
- `run.rs`: adds the third section, `RunConfig { watch, stack_override, rules }`.
- CLI: `[watch] repos`, `[stack] languages/areas`, local `rules.toml` next to `config.toml`,
  askama section, summary suffix.

## 4. Fetch and cache flow

1. Watched = open-PR repos + `[watch]`, validated as `owner/name`, deduplicated, sorted.
2. `policy_trees` (20 repos per request). Repos the listing did not reach: stale cached
   verdict if any, else an "unverified" row ("not checked: <reason>").
3. A repo GitHub cannot find: unverified row ("GitHub could not find this repo").
4. Policy files are matched case-insensitively by stem, treating `-` and `_` alike:
   `contributing`, `pull_request_template`, `ai_policy`, `aipolicy`, `code_of_conduct`.
   Files over 1 MB are skipped; at most 64 KB of a file is classified.
5. Fingerprint hit with age <= 7 days: use the cached verdict. Otherwise fetch blob text
   (`policy_blobs`, 20 per request) and classify.
6. If any file's text is missing, the repo is **not classified on partial evidence**: stale
   verdict if cached, else unverified.
7. Rows sort Ban, Restrict, Unknown, Disclose, Permit, then by repo name. Unknown sits *above*
   Disclose and Permit on purpose: "we could not tell" deserves attention before "fine".
8. The section is `Incomplete` if any request stopped early, any row has an error, or any row
   is served stale. `contrib-baton` then exits 1 and the banner says how many repos were checked.

Cache read failures and undecodable rows are warnings and count as misses, never fatal.

## 5. Stack inference

Query: `StackInputs`. Merged PRs `is:pr is:merged author:{login} -user:{login}` (first 100, repo
`primaryLanguage` and 5 topics) plus the user's own non-fork repos (first 100, `primaryLanguage`).

- A merged PR in someone else's repo counts **3**; an owned non-fork repo counts **1**.
- Shares are normalised per list, sorted by share then name, matched case-insensitively.
- Areas come from topics of merged-PR repos only (topics on your own repos describe the repo,
  not what you are known for).
- `[stack] languages/areas` **replaces** the inferred list with equal weights. An empty list
  means "none", not "infer". If both lists are given the request is skipped entirely.

## 6. Accuracy (HLD: "accuracy printed in CI")

Corpus: 50 real repos labelled by hand against the rubric, files saved verbatim.

| Set | Agreement | UNKNOWN share |
|-----|-----------|---------------|
| 50-repo set (rules were tuned on it, so optimistic) | **49/50 = 98%** | 15/50 = 30% |
| 14-repo holdout (labelled before the classifier ever ran) | **12/14 = 86%** | n/a |

History, so the numbers are not read as cleaner than they are:
- First run on the 50: 84% agreement, 32% UNKNOWN. Principled rule fixes followed (narrow ban
  term, "understand" must target code, "no AI" only as a parenthetical, wider disclose gap),
  giving 96%.
- A live run later exposed a word-boundary bug (`close` matched inside `disclose`, so "please
  disclose your AI usage" was read as a threat to close PRs). Fixed with `\b`; the 50-set rose
  to 98%: numpy, previously a disclose-vs-restrict miss, now agrees. I did not isolate whether
  this bug alone caused that miss. The holdout stayed 12/14. The holdout has therefore been
  *looked at twice*: once before the fix and once after. The fix came from a live-run
  observation, not from a holdout miss, but the claim "never tuned on" is only true of the
  fix's motivation, not of its being unseen.
- One label was corrected after reading more closely (ClickHouse/clickhouse-java: permit to
  restrict). Labels are one person's reading; there is no second labeller.
- Holdout misses: denoland/deno (human restrict, tool says ban) and immich-app/immich (human
  ban, tool says restrict; the lenient direction). The 50-set miss is godotengine/godot (human
  ban, tool restrict; also lenient).
- A test asserts no repo with a human **ban** label is called **permit**.
- CI floors: >= 80% and UNKNOWN <= 30% on the 50-set, >= 70% on the holdout. `ci.yml` runs the
  accuracy test with `--nocapture` so the numbers and every disagreement print. **CI has never
  run** (nothing is pushed).

## 7. Known limitations (do not hide these)

- **Files only.** A policy that lives outside `CONTRIBUTING`, the PR template, `AI_POLICY` and
  `CODE_OF_CONDUCT` in the repo root, `.github/` or `docs/` is invisible: a project website
  (apache/datafusion's rule sits partly on datafusion.apache.org), a wiki, `AGENTS.md`, a
  mailing-list decision (Gentoo, Servo). Those repos show UNKNOWN or a weaker level than the
  truth. UNKNOWN does not mean "no policy"; it means "none in the files I read".
- **UNKNOWN share is high.** 30% on the corpus (which over-represents big projects that have
  policies) and **7 of 10 on the author's own watch list**. All 7 were checked by hand against
  the real repos: none of the files read mentions AI at all (five have only a README). That is
  the tool working, not failing, but it means the section mostly says "go read it yourself".
- **Regex rules over prose are brittle.** Wording the rules do not anticipate is UNKNOWN or,
  worse, a plausible wrong level. A perf test only shows the worst case is fast, not that it is
  right. A sentence like "do not use AI agents here" as a bare list item still classifies as
  UNKNOWN. The `\b` bug above suggests other rules may carry the same class of defect; there was
  no systematic audit of every alternation.
- **Disclose can rest on a heading.** apache/iceberg-rust is DISCLOSE because its PR template has
  an "AI Disclosure" heading; the actual rules are behind a link the tool does not follow.
- **Licensing.** The corpus stores other projects' files verbatim (about 1.1 MB). They are small
  policy files, but whether redistributing them is fine for each licence has not been checked;
  see `policy_corpus/README.md`. Decide before making the repo public with the corpus in it.
- **`Budget::allow()` is conservative.** It uses the last observed cost (or 30 before the first
  page) as its estimate, so a nearly exhausted budget can stop 1-point queries early.
- Windows only was tested.

## 8. Tests (this phase)

Workspace total: **314 tests pass** (217 at the end of Phase 1), fmt and clippy `-D warnings` clean.
Several older tests were adapted: the store schema-version and table-count assertions, two `doctor`
expectations (schema v2), and three `run.rs` tests that counted requests or sections (they now assert what they were about: no Viewer
request, no SuiteStarts request, three sections).

- Unit: blocks (8), rules (10), classify (16 including word boundary), stack (8), dynamic
  queries (6), render (7 new + 4 snapshots updated and reviewed), config (3).
- `tests/policy_accuracy.rs`: the corpus and holdout.
- `tests/policy_stage.rs` (16, stateful fake GitHub): first run; second run fetches no text;
  changed OID re-fetches; changed rules re-classify; > 7 days refreshes (6 days does not);
  failed text fetch keeps the stale verdict and marks the section incomplete; failure with no
  cache shows unverified, not safe; rate-limited listing falls back to cache; repo not found;
  no contribution files; watched = PR repos + `[watch]` without duplicates; 25 repos need 2
  listing requests; stack inferred; override skips the request; stack failure is a warning;
  names travel as variables, never in query text.
- `tests/policy_perf.rs`: 64 KB prose 181 ms, 64 KB on one line 120 ms, 5000 list items 317 ms,
  64 files in 2.1 s (debug build).
- `tests/readonly.rs`: runtime-built queries are plain queries; the read-only check precedes the
  send in `post_dynamic` (source scan).
- `tests/store.rs`: migration v2 and the policy cache (5).
- CLI exit codes: policies shown with quote and summary suffix; unreadable files give exit 1;
  invalid local `rules.toml` gives exit 2 naming file, line and rule; a local rule override
  works; `[watch]` with a malformed entry warns; a second run makes no blob request.

## 9. Live check (real account, read-only)

32 GraphQL points cold (28 PR search + 1 listing + 1 text + 1 stack + 1 viewer), 31 warm. Ten
watched repos: 2 Restrict (ClickHouse/clickhouse-java, apache/datafusion), 1 Disclose
(apache/iceberg-rust), 7 Unknown. Inferred stack: Java 52%, TypeScript 8%, C++ 6%, HTML 6%,
Dart 5%. The live run found two real defects (the `close`/`disclose` bug and hyphenated file
names); both are fixed and tested.

## 10. Config reference

```toml
[watch]
repos = ["apache/datafusion", "owner/name"]   # added to the repos of your open PRs

[stack]
languages = ["Rust", "Java"]   # replaces the inferred list; [] means none
areas = ["database"]
```

`rules.toml` next to `config.toml`:

```toml
disable = ["restrict-strict-rules"]          # drop a bundled rule

[[policy]]                                   # same id = replace, new id = add
id = "my-rule"
level = "ban"
priority = 90                                # must sit in the band for its level
label = "my label"
pattern = '''\bno robots\b'''
```

An invalid regex or an out-of-band priority exits 2 and names the file, line and rule id.
