# contrib-baton

Know whose turn it is on every open-source pull request you have open, which issues you can still win, and which projects accept AI-assisted contributions, from one read-only command.

> **Status: design phase. There is no code yet.**
> This project is built in public, docs first. Each stage (problem research → PRD → design → build → release) is committed before the next one starts.

## What it will do (v0.3)

- **Your turn / their turn.** Every PR you have open, classified as waiting on you (changes requested, unresolved threads, failing CI, merge conflict) or waiting on maintainers, with how long it has waited.
- **CI approval limbo.** Flags first-time-contributor workflows stuck in `action_required`, and how long that repo usually takes to approve them.
- **Claim now.** Unassigned issues in your languages with no linked PR and no recent claim, ranked by a score whose every input is shown.
- **Repo policies.** Each repo's AI-contribution policy (ban / restrict / disclose / permit / unknown), quoting the exact line from its contributing docs.

## What it will never do

- Post, comment, claim, open PRs or push. It is read-only, and a test will enforce that.
- Use an LLM in the core. It runs with a GitHub token and nothing else.
- Send telemetry. Your token and your report stay on your machine.

## Design docs

| Doc | What's in it |
|---|---|
| [PROBLEMS.md](PROBLEMS.md) | 18 problems experienced contributors hit, and the tool's rules for itself |
| [docs/PRD.md](docs/PRD.md) | Goals, non-goals, requirements with acceptance criteria, success metrics, prior art |
| [docs/hlds/contrib-baton.md](docs/hlds/contrib-baton.md) | Architecture, alternatives considered, risks, implementation phases |
| [docs/diagrams/architecture.html](docs/diagrams/architecture.html) | Interactive architecture diagram (download and open in a browser) |

Planned stack: Rust (tokio, reqwest, graphql_client, rusqlite, askama), shipped as a single binary.

## Related projects

Other tools cover parts of this problem, and this project learns from them: [lumpen-mya/contrib-radar](https://github.com/lumpen-mya/contrib-radar) (will this repo merge my PR?), [Bryandero98/contrib-radar](https://github.com/Bryandero98/contrib-radar) (is this good first issue really available?), and [goodfirstissue.dev](https://goodfirstissue.dev). See [PRD § Prior art](docs/PRD.md#prior-art).

## How this is built

The design docs were drafted with AI assistance. Every decision in them was made and reviewed by the author. A tool about respecting projects' AI policies should be clear about its own.

## License

Dual-licensed under MIT OR Apache-2.0, the Rust ecosystem convention. The license files land with the first code commit.
