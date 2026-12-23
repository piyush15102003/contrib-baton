## What and why

## Checklist
- [ ] Read-only: no new GitHub write call (the tests in `crates/core/tests/readonly.rs` still pass)
- [ ] No LLM / AI SDK dependency added to either crate
- [ ] Tests added or updated for the behaviour I changed
- [ ] `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --all` pass
- [ ] AI-use disclosure: I used / did not use AI assistance for this change (say which, and that I reviewed every line)
