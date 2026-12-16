# Handoff

## Current status

Micromanager is a working Rust prototype with agent cards, global grouped checklists, Vim-style pane navigation and directory browsing, y/n confirmations, staging, persistent archive groups, lifecycle telemetry, and native CLI launch profiles.

The repository began as an `agentdesk` prototype. The product/executable is now `micromanager`. Internal names now use `micromanager` too (tmux socket, key table, `@micromanager_*` tags, `MICROMANAGER_*` variables). Compatibility: a running `-L agentdesk` workspace is reused and retagged, `AGENTDESK_*` variables are still exported and read, and `agentdesk/` data/config directories move to `micromanager/` behind a symlink once no workspace runs. See README.md before changing names.

## Recent fixes to preserve

1. A creation race falsely archived running agents. Pane references are now published only after initialization; reconciliation uses successful ownership-checked snapshots and recovers false archives.
2. A flat text list painted behind cards left provider/status fragments inside unrelated cards. Only the task panel renders the generic list; the agent panel renders cards directly.
3. Codex hook commands now go through the stable `codex-hook` shim, because a changed executable path made Codex skip the new, untrusted entries (status stuck at Unknown). Codex also emits SessionStart only with the first prompt. Shared Codex daemons lost per-agent hook identity. New direct Codex launches use `--no-daemon`; old sessions may remain Unknown. Unknown staging requires y/n and never changes telemetry to Idle.
4. Native Claude startup resume selection could leave users with a `cd ... && claude --resume ...` command and an exited pane. The application now selects saved conversation metadata itself and launches an explicit UUID. Hook-recorded native IDs support exact archived restoration; legacy archives use the picker.
5. Deleting an archived card removes its task/group/activity/resume metadata. Deleting an active card stops it and archives it. Both use y/n, not typed confirmation words.

## Validation

Unit tests cover reconciliation races/ownership, staging refusal, timer transitions, summaries, archive deletion, native UUID capture, and transcript metadata filtering. `tests/tmux_smoke.py` drives a real attached tmux client and fake provider process. It checks prefix navigation/resizing, focus borders, cards, pickers, task staging/cancellation, archiving, permanent deletion, and Ctrl-Q. `tests/profiles_smoke.py` checks argv forwarding, a shell wrapper profile, isolated Codex, exact UUID resume, and archived task transfer.

These tests deliberately do not contact providers. They verify that the exact native resume command is launched, not that a specific real historical conversation is accepted by Claude's installed version/account. The originally reported failed pane had already been deleted, so its preceding native error text was unavailable. If a real resume still fails, preserve the pane and inspect its exit status and the message above the retry command; do not automatically parse/execute arbitrary terminal output.

## Known limits / useful next work

- Task queue submission cannot detect an unsent draft in the provider's input box; users are told to leave it empty while tasks are queued.

- Importing an externally launched Claude session resumes it in a new process; it cannot adopt a live process or pane. Codex import is not implemented.
- Saved-session discovery covers local `.jsonl` history, not cloud history or every future storage format.
- Native conversation UUID capture requires hooks to be enabled/trusted. Missing telemetry stays Unknown.
- Archived Codex restoration starts a new Codex conversation; exact native Codex restore is not implemented.
- Text prompts use a built-in Vim subset (no registers beyond one unnamed register, no visual mode, no `.` repeat); the UI is designed for one attached client.
- Large profile menus and long task text could use richer scrolling/wrapping; session metadata scans are synchronous and bounded per file.
- The single Rust source file would benefit from a module split after functional stabilization.

## Safe manual smoke test

Build, start the app, create a fake/test-project agent, and verify n, directory browsing, pane focus, and Ctrl-Q. With the user's chosen account/project, resume a known inactive Claude conversation and verify its existing history appears. Do not submit a prompt or run project commands just to test resume. Check archived restoration returns to that same conversation and keeps its checklist. Verify Codex hook trust via `/hooks` before judging live status.

## Environment note

On the original development machine, Homebrew Cargo could not start because libgit2 referenced an older llhttp dylib name. A temporary `DYLD_LIBRARY_PATH` shim was used for local checks. This workaround is not part of the application or required on a healthy Rust toolchain. A socket-restricted sandbox also required escalation for isolated tmux integration tests.
