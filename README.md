# contrib-baton

Know whose turn it is on every open-source pull request you have open, which issues you can still win, and which projects accept AI-assisted contributions, from one read-only command.

> **Status: v0.3.0 is ready but not yet released.** All four sections work and are tested.
> Until the first GitHub release exists, install from source (below).

## Quick start (about 2 minutes)

**1. Install.** Once v0.3.0 is released, use one of the installers:

```sh
# macOS / Linux
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/piyush15102003/contrib-baton/releases/latest/download/contrib-baton-installer.sh | sh
```

```powershell
# Windows
powershell -ExecutionPolicy Bypass -c "irm https://github.com/piyush15102003/contrib-baton/releases/latest/download/contrib-baton-installer.ps1 | iex"
```

Or build it from source (needs Rust; the first build takes several minutes):

```sh
cargo install --git https://github.com/piyush15102003/contrib-baton contrib-baton
```

**2. Give it a token.** If you use the GitHub CLI, you are done: it reads `gh auth token`.
Otherwise set `GITHUB_TOKEN` to a token with the `repo` scope (`public_repo` is enough if
you only care about public repos). It needs read access only.
Note that the `gh` token usually carries write scopes too (`repo`, `workflow`); contrib-baton
only ever sends GraphQL queries, but if you want the token itself to be harmless, give it a
classic token with just `public_repo`.

**3. Check, then run.**

```sh
contrib-baton doctor   # token, scopes, rate limit, cache: all should say OK
contrib-baton          # writes report.html in the current folder
```

Open `report.html` in a browser. The command prints one summary line, for example
`wrote report.html — 2 your turn, 5 their turn, 0 unknown, 15 to claim (21 GraphQL points)`.
Exit code `0` means every section is complete, `1` means the report is partial (rate limit,
network), and `2` means a token or config problem.

## Configure (optional)

`contrib-baton doctor` prints where the config file lives. Every key is optional:

```toml
[github]
login = "your-login"          # only needed when the token has no user (GitHub Actions)

[watch]
repos = ["apache/datafusion"] # also report the AI policy of these repos

[stack]
languages = ["Rust", "Java"]  # replaces the languages inferred from your merged PRs

[issues]
enabled = true                # false: no Claim now section, no issue requests
show_banned = false           # true: also list issues from repos that ban AI help
max = 15                      # rows in Claim now
min_stars = 10                # skip label-search issues from smaller repos

[score]                       # weights of the five score inputs (each >= 0)
task_fit = 0.30
maintainer_activity = 0.25
review_speed = 0.20
outside_merge_rate = 0.15
freshness = 0.10
```

A `rules.toml` next to the config overrides the bundled AI-policy rules and claim phrases
(same `id` replaces, new `id` adds, `disable = ["id"]` removes).

## What it does (v0.3.1)

- **Your turn / their turn.** Every PR you have open, classified as waiting on you (changes requested, unresolved threads, failing CI, merge conflict) or waiting on maintainers, with how long it has waited.
- **CI approval limbo.** Flags first-time-contributor workflows stuck in `action_required`, and how long that repo has been seen to take to approve them.
- **Claim now.** Open issues with no assignee, no linked open PR and no claim comment in the last 30 days, from repos you already have merged PRs in and from `good first issue` / `help wanted` searches in your languages. Issues opened by bots, labelled for AI agents, or (from searches) in repos with no licence are dropped. Ranked by a score whose five inputs (task fit, maintainer activity on the issue, review speed, outside merge rate, freshness) are each shown, with unknown inputs counted as zero; the weights follow published research on which first contributions get merged (see [issue-finder §10](docs/lld/issue-finder.md)). Repos that ban AI-assisted contributions are hidden unless you ask for them.
- **Repo policies.** Each repo's AI-contribution policy (ban / restrict / disclose / permit / unknown), quoting the exact line from its contributing docs.

## What it will never do

- Post, comment, claim, open PRs or push. It is read-only, and a test enforces that (one request site, queries only).
- Use an LLM in the core. It runs with a GitHub token and nothing else.
- Send telemetry. Your token and your report stay on your machine.

## Design docs

| Doc | What's in it |
|---|---|
| [PROBLEMS.md](PROBLEMS.md) | 18 problems experienced contributors hit, and the tool's rules for itself |
| [docs/PRD.md](docs/PRD.md) | Goals, non-goals, requirements with acceptance criteria, success metrics, prior art |
| [docs/hlds/contrib-baton.md](docs/hlds/contrib-baton.md) | Architecture, alternatives considered, risks, implementation phases |
| [docs/diagrams/architecture.html](docs/diagrams/architecture.html) | Interactive architecture diagram (download and open in a browser) |

Stack: Rust (tokio, reqwest, graphql_client, rusqlite, askama), shipped as a single binary. See [docs/dev.md](docs/dev.md) to build and test.

## Related projects

Other tools cover parts of this problem, and this project learns from them: [lumpen-mya/contrib-radar](https://github.com/lumpen-mya/contrib-radar) (will this repo merge my PR?), [Bryandero98/contrib-radar](https://github.com/Bryandero98/contrib-radar) (is this good first issue really available?), and [goodfirstissue.dev](https://goodfirstissue.dev). See [PRD § Prior art](docs/PRD.md#prior-art).

## How this is built

The design docs were drafted with AI assistance. Every decision in them was made and reviewed by the author. A tool about respecting projects' AI policies should be clear about its own.

## License

Dual-licensed under MIT OR Apache-2.0, the Rust ecosystem convention.
