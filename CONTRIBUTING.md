# Contributing to Azalea

Thanks for your interest in contributing!

## Getting started

1. Fork the repository
2. Clone your fork
3. Install the prerequisites listed in the [README](README.md#prerequisites) (Rust and the platform libraries)
4. Run `cargo run -p azalea-gpui` from the repo root to start the app

Node.js 22+ is needed only for the web dashboard: run `npm install`, then `npm run dev:web`.

## Development workflow

- App UI: `apps/azalea-gpui/` (Rust, GPUI)
- App backend: `crates/azalea-core/` (SSH, files, storage, keychain, sync)
- Sync server: `services/azalea-server/` (Axum, SQLite)
- Web dashboard: `apps/azalea-server-web/` (Next.js)

`apps/desktop/` is the earlier Tauri app. The phone builds still come from it; desktop changes go in the two folders at the top.

Before submitting a PR:

```bash
cargo fmt --all --check
cargo clippy -p azalea-core -p azalea-gpui --all-targets -- -D warnings
cargo test -p azalea-core -p azalea-gpui
(cd services/azalea-server && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test)
npm run typecheck && npm run lint && npm test   # web dashboard and release scripts
```

## Code style

- Match existing patterns in the file you're editing
- Keep changes focused - one feature or fix per PR
- Rust: run `cargo fmt` before committing
- Users see the change? Add a line to the top section of [CHANGELOG.md](CHANGELOG.md)

## Reporting issues

Include:

- OS and version
- Azalea version
- Steps to reproduce
- Expected vs actual behavior

## License

By contributing, you agree that your contributions will be licensed under the GNU Affero General Public License v3.0 (AGPL-3.0).
