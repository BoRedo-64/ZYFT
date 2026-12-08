# Contributing to ZYFT

Thanks for helping! Bug reports, ideas and pull requests are all welcome.

## Reporting bugs

Open an [issue](https://github.com/BoRedo-64/ZYFT/issues/new/choose) with
your `zyft --version`, distro, compositor, GTK version (`pacman -Q gtk4`) and
steps to reproduce. Logs help: run `RUST_LOG=debug zyft` from a terminal.
Please remove personal file or folder names from logs and screenshots.

## Development

```sh
sudo pacman -S --needed rust gtk4 base-devel pkgconf
make run ARGS=/some/folder   # debug build
make test
make lint                    # cargo fmt --check + clippy, warnings are errors
```

If the daemon is running (`zyft --daemon`), stop it first (`pkill -x zyft`) or
your new build will just forward to the old one.

Ground rules:

- **Never lose user data.** File operations write to a temporary name and
  rename on success; destructive actions go to the Trash and are undoable.
  New file operations need tests in `tests/` on temporary folders only.
- **Stay fast.** Do not block the GTK main thread on I/O; load folders and run
  operations in the background. Check cold start with
  `scripts/bench_startup.sh` and idle CPU with `scripts/measure_idle.sh`.
- **Keep dependencies small.** Prefer GTK/GIO over a new crate.
- Run through the relevant lines of [TESTING.md](TESTING.md) by hand for UI
  changes.

## Pull requests

1. Fork, branch from `main`, keep each PR to one change.
2. `make lint test` must pass (CI runs the same).
3. Add a line under `## [Unreleased]` in [CHANGELOG.md](CHANGELOG.md).
4. For visible changes, attach a screenshot. Use `make screenshots` (made-up
   demo files in a headless session) rather than a capture of your own folders.

## Releasing (maintainers)

ZYFT follows [Semantic Versioning](https://semver.org/).

1. Bump `version` in `Cargo.toml`, run `cargo build` to update `Cargo.lock`.
2. In `CHANGELOG.md`, rename `[Unreleased]` to `[X.Y.Z] - YYYY-MM-DD`, add a
   new empty `[Unreleased]`, and update the links at the bottom.
3. Update the version in the README's "From a release" install commands.
4. Commit (`Release vX.Y.Z`), then `git tag vX.Y.Z && git push --follow-tags`.
5. The Release workflow builds the tarball and publishes the GitHub release
   with the changelog section as notes.

By contributing you agree that your contributions are licensed under the
[MIT License](LICENSE).
