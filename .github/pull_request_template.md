## What and why

<!-- What this changes and the problem it solves. Link an issue if there is one. -->

## How it was tested

<!-- Windows build, display setup, what you ran. For performance changes: the benchmark suite and numbers, both sides on the same build. -->

- [ ] `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` pass
- [ ] New user-visible text goes through `ui::lang::t` with a Vietnamese translation
- [ ] Follows the [ground rules](../CONTRIBUTING.md#ground-rules): public APIs only, nothing injected, no admin rights
