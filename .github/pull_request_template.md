## What and why

<!-- What this changes and the problem it solves. Link an issue if there is one. -->

## How it was tested

<!-- Windows build, display setup, what you ran. For performance changes: the benchmark suite and numbers, both sides on the same build. -->

## Screenshots

<!-- For anything you can see (layout, text, icons, animation): before and after, or a short GIF. If text changed, also a
language with longer words than English, and say your display scaling (100%, 150%...). Crop or blur anything private.
Not needed for changes nobody sees. -->

- [ ] `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` pass
- [ ] Changes you can see come with screenshots (or there is nothing to see)
- [ ] New user-visible text goes through `ui::lang::t` with a Vietnamese translation
- [ ] Follows the [ground rules](../CONTRIBUTING.md#ground-rules): public APIs only, nothing injected, no admin rights
