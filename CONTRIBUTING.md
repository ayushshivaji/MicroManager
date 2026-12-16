# Contributing to Micromanager

Thanks for helping. Bug reports, fixes, documentation and ideas are all welcome. Participation is covered by the [Code of Conduct](CODE_OF_CONDUCT.md).

## Before you start

- **Bugs:** open an issue with the bug report template. Include your OS, `tmux -V`, `micromanager --version`, and the agent CLI involved (Claude Code or Codex) with its version.
- **Features:** open an issue or a discussion first for anything larger than a small fix, so we can agree on the behavior before you write code.
- **Security problems:** do not open a public issue. See [SECURITY.md](SECURITY.md).

## Development setup

You need Rust (edition 2024, stable), tmux 3.x and Python 3. Claude Code and Codex are not needed for the tests: they use fake provider executables.

```sh
git clone https://github.com/ayushshivaji/MicroManager
cd MicroManager
cargo build
./target/debug/micromanager
```

Agents started from a debug build call back into `target/debug/micromanager`. To try changes on a running workspace without restarting agents, rebuild and run `micromanager refresh`.

## Checks

Run all of these before opening a pull request; CI runs the same on macOS and Ubuntu:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build
python3 tests/tmux_smoke.py
python3 tests/profiles_smoke.py
shellcheck install.sh   # if you changed the installer
```

The smoke tests start private tmux servers in temporary directories with fake `claude`/`codex` programs. They need permission to create local sockets; a sandbox that denies sockets is an environment problem, not a regression.

Add a targeted regression test when you change launch arguments, resume IDs, pane ownership, focus, confirmation dialogs, staging or queueing.

## Ground rules

Read [AGENTS.md](AGENTS.md) and [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) first. The most important invariants:

- **Never submit a task automatically.** Staging pastes without Enter. The only exception is a task the user explicitly queued (q, then y), submitted after hooks report the agent Free.
- **Status comes from lifecycle hooks**, never from terminal output or silence.
- **Never restart a user's agent** to update the UI; `micromanager refresh` reloads sidebars only.
- **Commands are argv arrays.** No implicit shell; quote variables in explicit shell profiles.
- **Tests stay isolated:** override `HOME`/`XDG_*`/`CODEX_HOME`, and never touch the real user's hooks or transcripts.
- The `agentdesk`/`AGENTDESK_*` names are compatibility shims for workspaces started before the rename. Keep them.

The application currently lives in one file, `src/main.rs`. A split into modules is welcome as its own pull request that changes no behavior.

## Pull requests

- Keep each pull request to one change, and describe what it fixes and how you tested it.
- Update the README and docs when controls, behavior or limitations change.
- Do not commit local databases, transcripts, credentials, binaries, or machine-specific profiles.
- By contributing, you agree that your contribution is dual-licensed under MIT OR Apache-2.0, as described in the [README](README.md#license).

## Releases (maintainers)

1. Bump `version` in `Cargo.toml` and run `cargo build` so `Cargo.lock` follows.
2. Commit, then tag `vX.Y.Z` (it must match `Cargo.toml`) and push the tag.
3. `.github/workflows/release.yml` builds macOS and Linux binaries and publishes the GitHub Release with checksums, `VERSION` and `install.sh`. The curl installer always reads the latest release.
