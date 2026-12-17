# Contributing to Azalea

Thanks for your interest in contributing!

## Getting started

1. Fork the repository
2. Clone your fork
3. Install the prerequisites listed in the [README](README.md#prerequisites) (Rust 1.100+, platform libraries; Node.js 22+ for the web dashboard)
4. Run `cargo run -p azalea-gpui` to start the desktop app
5. Run `npm install` from the repo root if you work on the web dashboard or the phone app

## Development workflow

- **Desktop app**: `apps/azalea-gpui/` - Rust + GPUI (UI, terminal, dialogs)
- **Backend**: `crates/azalea-core/` - Rust (SSH, SFTP, storage, keychain, sync, AI)
- **Phone app**: `apps/desktop/` - the earlier Tauri + React app, still built for Android and iOS
- **Shared types**: `packages/shared/`
- **Sync server**: `services/azalea-server/` - Rust (Axum + SQLite)
- **Web dashboard**: `apps/azalea-server-web/` - Next.js

Before submitting a PR:

```bash
npm run typecheck
npm run lint
npm test
npm run build --workspace @azalea/desktop
cargo fmt --all --check
cargo clippy -p azalea-core -p azalea-gpui --all-targets -- -D warnings
cargo test -p azalea-core -p azalea-gpui
(cd services/azalea-server && cargo fmt --check && cargo clippy && cargo test)
```

## Code style

- Match existing patterns in the file you're editing
- Keep changes focused - one feature or fix per PR
- Rust: run `cargo fmt` before committing

## Reporting issues

Include:

- OS and version
- Azalea version
- Steps to reproduce
- Expected vs actual behavior

## License

By contributing, you agree that your contributions will be licensed under the GNU Affero General Public License v3.0 (AGPL-3.0).
