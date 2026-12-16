# Working on Micromanager

Read README.md and docs/ARCHITECTURE.md first; docs/HANDOFF.md describes recent fixes and remaining validation.

## Build and verify

- Rust 2024 project; the application currently lives in `src/main.rs`.
- Run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test`.
- Build before running the Python integration tests: `cargo build`, then `python3 tests/tmux_smoke.py` and `python3 tests/profiles_smoke.py`.
- Tests need permission to create local tmux sockets. They use private temporary directories and fake CLIs. A sandbox denying sockets is an environment failure, not proof of a code regression.
- Use targeted regression tests when changing launch arguments, native resume IDs, ownership, focus, confirmation dialogs, or staging.

## Invariants

- Never submit a staged task automatically. Bracketed paste must not send Enter or clear drafts. The only exception is a task the user explicitly queued with q and confirmed with y: the coordinator submits it (paste, then Enter) only after hooks report the agent Free, one task per turn. Never queue implicitly or for Unknown agents.
- Busy/waiting agents refuse staging. Unknown requires explicit y/n confirmation and remains Unknown.
- Do not infer idle from terminal output silence.
- Publish a new agent's pane/window references only after ownership markers and sidebar panes exist. Blank references mean initialization, not an exited process.
- Reconciliation may archive only after a successful tmux snapshot. Verify ownership as well as pane/window IDs, which tmux can reuse.
- One shared database supplies both sidebars. Do not paint a flat agent list under the cards: residual text caused misleading provider/status labels.
- Archived Claude restoration must pass its exact saved UUID to `claude --resume UUID`, retaining the checklist and launch hooks. Never interpret a printed command as authorization to execute arbitrary text.
- Stop/delete use y/n. Deleting an active card archives it; deleting an archived card removes its checklist/metadata transactionally.
- Pass commands as argv arrays. Explicit shell wrapper templates must keep variable values quoted.

## Compatibility and live workspaces

Internal names use `micromanager` (tmux socket and key table, `@micromanager_*` tags, `MICROMANAGER_*` variables, data/config directories). Remaining `agentdesk`/`AGENTDESK_*` references are deliberate compatibility shims for workspaces and agents started before the rename: the legacy socket fallback, tag migration, legacy env exports and reads, the directory symlink, and recognizing old Codex hook entries. Do not remove them while such workspaces may still run. See README.md.

Do not kill a user's provider process to refresh UI code. `micromanager refresh` restarts sidebars and starts the coordinator. Coordinator instances release their lock when they detect an executable change. Keep the executable path stable because callbacks reference it.

Tests must override HOME/XDG/CODEX directories when installing fake hooks. Never use the real user's hook files or transcripts as destructive test fixtures. Do not commit local databases, transcripts, credentials, executable artifacts, or machine-specific launch profiles.

## Source organization

The single source file contains tmux setup, storage, profiles, pickers, lifecycle telemetry, staging, reconciliation, and tests. A future split into modules is reasonable, but preserve behavior and test it independently from feature work. Keep the repository's documentation synchronized with actual controls and limitations.
