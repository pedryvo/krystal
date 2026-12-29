# Contributing to Krystal (`kde35-rs`)

Thank you for your interest in contributing to **Krystal**!

## Architecture & Core Rules

Before submitting a pull request, please review [AGENTS.md](AGENTS.md) and [docs/ipc_mcp_contracts.md](docs/ipc_mcp_contracts.md):

1. **Read-Only Reference:** Never modify anything inside `reference/`. Upstream TDE/KDE 3.5 repositories are used strictly as read-only visual and SVG references.
2. **Zero Hardcoded UI Tokens:** All colors, corner radii, shadows, and fonts must come from `theme-engine` (`themes/*.toml`).
3. **Physical HiDPI Rendering:** Text (`cosmic-text`) and SVG icons (`resvg` + `tiny-skia`) must respect the physical `scale_factor`.
4. **AI Safety:** Any destructive or batch AI action in `app-files` (`krate`) must require an explicit visual diff confirmation modal and a valid confirmation token.
5. **Plugin & IPC Contracts:** Keep [docs/ipc_mcp_contracts.md](docs/ipc_mcp_contracts.md) and `plugin.toml` manifests updated when adding or modifying RPC/D-Bus/MCP endpoints.

## Development Workflow

```bash
# 1. Check formatting, lints, and workspace tests
cargo fmt --all -- --check
cargo clippy --workspace -- -D warnings
cargo test --workspace

# 2. Check DRM/KMS compositor feature
cargo check -p compositor --features drm-kms

# 3. Validate packaging scripts and templates
./scripts/test-packaging.sh
```

## Pull Requests

- Keep PRs focused and well-scoped.
- Ensure all CI checks (`cargo fmt`, `cargo clippy`, `cargo test`, `drm-kms`, and `test-packaging.sh`) pass before requesting review.
- By contributing, you agree that your contributions are licensed under the **GNU General Public License v3.0 (GPL-3.0)**.
