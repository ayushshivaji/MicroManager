# Micromanager

[![Release](https://img.shields.io/github/v/release/ayushshivaji/MicroManager)](https://github.com/ayushshivaji/MicroManager/releases)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)
![Rust](https://img.shields.io/badge/rust-2024-orange?logo=rust)
![tmux](https://img.shields.io/badge/tmux-3.x-1BB91F?logo=tmux&logoColor=white)
![Works with](https://img.shields.io/badge/agents-Claude%20Code%20%7C%20Codex-8A63D2)

**Run a fleet of Claude Code and Codex agents from one terminal, and always know which one needs you.**

![Micromanager running four Claude Code and Codex agents: live status cards on the left, the active agent in the middle, and per-agent task checklists on the right. A task is queued and sent automatically when its agent turns Free, then the sidebars auto-collapse.](docs/demo.gif)

Micromanager is a Rust + tmux workspace for keeping coding agents and their unfinished tasks visible. Native Claude Code or Codex runs in the center. Live status cards sit on the left, and a checklist of tasks for each agent sits on the right. Closing the interface leaves every agent running.

### Why

Running several agents in separate terminals means constantly checking which one finished, which one is waiting for permission, and what you meant to ask next. Micromanager turns that into a glanceable board.

- **Live status from lifecycle hooks:** Working (with turn timer and current tool), Needs you, Free, Interrupted. Status is never guessed from terminal output.
- **Task checklists per agent:** stage a task into the prompt without sending it, or queue it with `q`. Queued tasks are sent only when the agent reports Free, and checked off when that turn finishes.
- **Resume anything:** restore archived agents with their exact Claude session, or import sessions you started elsewhere with fzf-style search.
- **Built for long sessions:**
  - vi scrollback and pane-clipped mouse copy.
  - Ctrl+click opens links in the background browser.
  - Card search and reordering.
  - Auto-collapsing sidebars for small screens.
- **Safe by design:**
  - Commands run as argv with no shell.
  - Tasks are never auto-submitted unless you explicitly queued them.
  - Agents are never restarted to update the UI.

Micromanager uses a private tmux backend. You navigate the app rather than switching your existing tmux sessions. Closing the interface leaves agents running.

## Install

macOS (Apple Silicon or Intel) and Linux (x86_64 or ARM64, any distribution):

```sh
curl -fsSL https://github.com/ayushshivaji/MicroManager/releases/latest/download/install.sh | sh
micromanager
```

What the installer does:
1. **Installs tmux if it's missing**, using Homebrew on macOS or apt, dnf, yum, pacman, zypper or apk on Linux. It uses `sudo` when needed and shows the command first.
2. **On Linux with a desktop**, installs `xclip` (X11) or `wl-clipboard` (Wayland), so copying reaches the system clipboard.
3. **Downloads the prebuilt binary** for your platform from the latest GitHub Release, verifies its SHA-256 checksum, and installs it to `~/.local/bin/micromanager`. It adds that directory to your PATH once, if needed.
4. **Checks for agent CLIs.** If neither Claude Code nor Codex is installed, it shows how to install them, and can run Claude Code's official installer if you say yes. Agent CLIs are never installed silently.

**Running it again is safe.**
- If you're up to date, it does nothing.
- If a newer release exists, it upgrades in place. A running workspace is reloaded with `micromanager refresh`, and your agents keep running.
- It never touches your tasks or agent data.

Options: `--version v0.3.0` (install a specific release), `--dir PATH` (install location), `--force` (reinstall), `--no-deps` (skip tmux and clipboard tools), `--yes` (no prompts). Pass them after `sh -s --`, for example `curl -fsSL …/install.sh | sh -s -- --version v0.3.0`.

**Uninstall:** `rm ~/.local/bin/micromanager`. Agent data and checklists live in `~/.local/share/micromanager`; delete that too to remove everything.

Check the installed version with `micromanager --version`.

### Build from source

Requires Rust (edition 2024) and tmux 3.x.

```sh
cargo install --git https://github.com/ayushshivaji/MicroManager --locked
```

Hooks call Micromanager by its install path, so upgrade in place rather than moving the binary. After rebuilding, run `micromanager refresh` to reload the sidebars without restarting agents.

### Releases

Pushing a version tag (`vX.Y.Z`, matching `Cargo.toml`) runs `.github/workflows/release.yml`. It builds static binaries for macOS and Linux, then publishes a GitHub Release containing the archives, their checksums, `VERSION` and `install.sh`. The installer always reads from the latest release.

## Small screens

Press Ctrl-Space b (or run `micromanager layout toggle`) to switch on auto-collapse:
- Sidebars you aren't using shrink to a 3-column strip. The left strip shows a status dot per agent, with `▸` marking the current one; the right strip shows the open-task count.
- Moving into a sidebar (Ctrl-Space h/l or a click) expands it to a readable width: at least 32 columns for agents and 46 for tasks, capped at 45% of the window unless your saved width is larger.
- Moving back to the terminal collapses it again.

The mode is remembered. Press Ctrl-Space b again to return to fixed widths; your saved widths are never changed by auto-collapse.

## Controls

| Keys | Action |
| --- | --- |
| Ctrl-Space, h/j/k/l | Focus the pane left/down/up/right |
| Ctrl-Space, Ctrl-h/j/k/l | Resize; repeat while holding Ctrl |
| Ctrl-Space, b | Toggle auto-collapsing sidebars (see Small screens) |
| Ctrl-Space, H/J/K/L | Alternative repeatable resize keys |
| Ctrl-Space, [ or PageUp | Scroll back in the focused pane (tmux copy mode, vi keys: j/k, Ctrl-u/d, g/G, / search, v select, y copy, q exit) |
| Mouse wheel | Scroll back in Claude panes; full-screen apps such as Codex handle the wheel themselves |
| Drag / double-click / triple-click in the middle terminal | Select text, a word, or a line, clipped to that pane, and copy it on release ("Copied") |
| Ctrl-Space, z | Zoom the focused pane to the full window and back |
| Ctrl-Q | Leave the interface from any pane; agents keep running |
| j/k or arrows | Move through cards, tasks, and pickers |
| gg / G | First / last entry in the sidebars |
| Enter on an active card | Activate its agent terminal |
| n on the left | Create an agent, resume a saved Claude conversation, import one launched elsewhere, or type a custom command |
| Ctrl+click a link | Open it in your browser in the background (`open -g`); focus stays in the terminal. Only http/https links open. Shift+click is untouched and stays with your terminal |
| r on the left | Rename the selected agent |
| / on the left | Search cards (fzf-style, by name, backend, or directory); Enter jumps to the highlighted agent, Esc stops typing, Esc again clears |
| J / K on the left | Move the selected card down / up within Active or Archived; the order is saved and the task pane follows it |
| d or Delete on the left | Stop and archive an active agent; permanently remove an archived card and its checklist |
| s on an archived card | Restore it; Claude resumes its saved conversation |
| h/l in tasks | Collapse/expand a group |
| Space in tasks | Toggle a checkbox or group |
| a / e in tasks | Add / edit a task |
| c in tasks | Capture the latest tmux copy-buffer text into an editable task |
| r or R in tasks | Stage the selected task in its source terminal |
| q in tasks | Queue the selected task to be submitted when its agent's turn ends (y/n); q again removes it |
| d or Delete in tasks | Delete a task |

Stop/delete confirmations use a single **y/n**, without Enter. Escape cancels. Both sidebars have a collapsible Archived section; expansion state and pane widths are saved. On the left, Archived is anchored immediately above the help area, with active and archived cards scrolling independently. Pane borders highlight keyboard focus independently of agent status colors.

The directory picker uses j/k to select, l to enter a folder, h to go up, and Enter on **Use this directory** to confirm. Press p to type a path and . to toggle hidden folders.

### Editing text

Every text prompt (task add/edit/capture, agent name, rename, directory path) is a small Vim-style editor with a visible cursor. It opens in **INSERT** mode, so typing works as usual: arrows, Home/End, Backspace/Delete, Ctrl-U (delete to line start), Ctrl-W (delete word). Esc switches to **NORMAL** mode; Esc again cancels. Enter saves from either mode.

Normal mode supports `h j k l`, `0 ^ $`, `w b e` / `W B E`, `gg G`, `f F t T ; ,`, counts (`3w`, `d2w`), operators `d c y` with any motion or `iw`/`aw` (`dw`, `cw`, `ciw`, `daw`, `d$`, `dfx`), `dd cc yy`, `x X D C s S r ~ J`, `p P`, `i a I A o O`, `u` undo and Ctrl-R redo. Multi-line tasks keep their column with j/k. The mode and any pending command show under the text.

## Tasks and status

Select terminal text in tmux copy mode and copy it, then press c in the task pane. Review the text before saving it as one task. Tasks you stage or keep as notes are completed manually; only a task sent by the queue is checked off automatically (see Queue below).

Working cards are yellow and show elapsed turn time plus the latest tool or command. Messages you type while an agent is working join the running turn and do not restart its timer. Pressing Esc in Claude Code ends the turn too: Claude fires no hook for that, but it records an interrupt marker in its transcript, so the card turns **Interrupted** (Free) within about a second and the timer stops. An interrupted agent's queued tasks wait until it next finishes a turn you started, so Esc never triggers the next queued task. Codex interrupts are not detected yet. Free cards are green. Waiting-for-input and Unknown are labeled separately. Status comes from lifecycle events, not output silence.

Staging uses bracketed paste and **never sends Enter** or clears an existing draft. Review the input and submit it yourself. Busy or approval-waiting agents refuse staging. When telemetry is Unknown, y/n asks whether the agent is ready at its prompt; declining preserves the pending task.

**Queue** (q, then y) is the one explicit exception to never submitting: a queued task is pasted **and submitted with Enter** once lifecycle hooks report its agent Free and it has stayed Free for a second. If the agent is already Free when you queue, the task goes right away. Each agent receives one queued task per turn, in queue order, shown as ⏵1, ⏵2 in the task list. Busy and waiting agents keep their queue until the turn ends. Unknown agents refuse queueing, because there is no signal for the end of the turn. Completing, deleting, or pressing q again removes a task from the queue. Restoring an archived agent clears its queue. While its turn runs, the submitted task shows ▶. When that turn ends normally (the agent's Stop hook), the task is checked off. A turn interrupted with Esc, or a session that ends, leaves it unchecked so you can retry it. Leave the prompt empty while tasks are queued: a draft in the input box would be submitted along with the task. Plain q in the task pane no longer detaches; use Ctrl-Q.

Claude gets launch-scoped hooks through `--settings`. Codex launches with `--no-daemon` so callbacks inherit the correct per-agent identity. Codex hook configuration is merged with existing configuration and backed up before changes. Review/trust those hooks using Codex's `/hooks` interface.

**Codex status Unknown.** Codex trusts each `hooks.json` entry by its exact command and skips untrusted hooks, so Micromanager's Codex hooks call a stable shim, `<data dir>/codex-hook`, instead of the executable path. Rebuilding or moving `micromanager` rewrites only the shim, and trust survives. Older entries that pointed at `target/debug`, `~/.cargo/bin` or the `agentdesk` prototype are replaced in place, and other hooks are left alone. After upgrading, run `micromanager codex-hooks` (or launch a Codex agent), then open `/hooks` in Codex and trust the Micromanager entries once. Codex sends its first hook event only when a session gets its first prompt. A freshly started Codex card therefore stays **Unknown** until you send one, and the card says so. If it is still Unknown after a prompt, the hooks are untrusted. Authentication, sandbox policies, and permission settings are not overridden.

## Resume Claude conversations

Choose **Claude · resume session** under n, select the project directory, and choose a saved conversation with j/k and Enter. Press / in either conversation picker for fzf-style fuzzy search: type characters in order (`mmfix` matches `MicroManager · fix …`), separate terms with spaces to require all of them, and use uppercase to make matching case-sensitive. Tight and word-start matches rank first, and matched characters are highlighted. While typing, ↑/↓ or Ctrl-j/k/n/p move, Enter picks, Ctrl-U clears, Ctrl-W deletes a word, and Esc stops typing while keeping the filter. A second Esc clears the filter; a third cancels. Micromanager reads local conversation metadata and launches `claude --resume SESSION_UUID` directly; it does not ask you to paste a generated command into another terminal.

**Claude · import session** brings in a conversation you started outside Micromanager (another terminal, a custom wrapper or flags). It skips the directory picker and lists recent conversations from every project, newest first, as `project · title`. The card opens in the conversation's recorded working directory with `claude --resume SESSION_UUID` and Micromanager hooks, so status, checklists and archived restore work as for any other card. Exit the original process first: two processes on one conversation conflict. If the transcript changed in the last two minutes, Micromanager asks y/n before importing. The picker parses only the 300 most recently modified transcripts and skips conversations whose directory no longer exists. A live process cannot be moved into the private tmux server; import resumes the conversation in a new process.

**Claude · continue latest** uses Claude's `--continue` behavior for the chosen directory.

Lifecycle events save the native session UUID. Restoring an archived Claude card with s uses that UUID and keeps its checklist. Older archived cards without a recorded UUID first show the saved-conversation picker. Codex archived restoration currently starts a new Codex conversation.

Resume discovery reads local `.jsonl` files under `$CLAUDE_CONFIG_DIR/projects` (default `~/.claude/projects`) and filters by project directory. Cloud conversations and alternative transcript formats are not currently indexed. The native CLI still controls authentication and whether a conversation can be resumed.

## Typed custom commands

Choose **Claude · custom command** or **Codex · custom command** under n, pick the directory, and type the command line. The field is pre-filled with `claude ` or `codex `; for example `claude --model opus --permission-mode plan`, or `ANTHROPIC_LOG=debug /opt/bin/claude --verbose`. Micromanager splits the line like a shell does for quoting (`'...'`, `"..."`, backslashes), then runs it as an argument array. **No shell runs**: `&& | ; < > ( )`, `$VAR`, `$(...)` and backticks are refused rather than passed through as arguments. Leading `NAME=value` words become environment variables (`MICROMANAGER_*` and `AGENTDESK_*` are reserved). The program must exist on PATH or at the given path.

When the program is `claude` or `codex`, named directly or by path, the usual hooks are added (`--settings` and `--no-daemon`), so status, queueing and resume capture work. Wrapper programs run as typed. The command is stored with the card. Restoring an archived custom Claude card reruns it with `--resume UUID`, after dropping any typed `--resume`/`--continue`; a custom card restored without a recorded ID starts fresh. From scripts: `micromanager run claude|codex DIRECTORY NAME 'COMMAND LINE'`. For reusable commands or shell functions, use a profile (below).

## Launch profiles

Reusable launch commands live in `$XDG_CONFIG_HOME/micromanager/profiles.json`, defaulting to `~/.config/micromanager/profiles.json`. Each entry appears under n:

```json
{
  "work": {
    "label": "Work Claude",
    "backend": "claude",
    "command": ["claude", "--effort", "high"]
  }
}
```

| Field | Meaning |
|---|---|
| `backend` | `claude` or `codex` (required) |
| `command` | Argument array (required). Not run through a shell unless you name one |
| `label` | Menu text; defaults to the entry's key |
| `directory` | Fixed project directory: the card always opens there and the directory picker is skipped |
| `resume` | `true` asks for a saved Claude conversation and passes its UUID (Claude only) |

Profiles reload each time the menu opens. When `command` runs `claude` or `codex` directly, Micromanager adds its hooks itself. A wrapper (a script or shell function that eventually starts Claude) must forward them: Micromanager exports `$MICROMANAGER_SETTINGS` (the hook settings for `--settings`), `$MICROMANAGER_RESUME_ID` (the conversation UUID when resuming or restoring, otherwise empty) and `$MICROMANAGER_AGENT_ID` (the card). For example, a shell function defined in your rc file, with a resume variant:

```json
{
  "mywrapper": {
    "label": "My wrapper",
    "backend": "claude",
    "directory": "~/projects/app",
    "command": ["zsh", "-ic", "function claude() { command claude --settings \"$MICROMANAGER_SETTINGS\" ${MICROMANAGER_RESUME_ID:+--resume \"$MICROMANAGER_RESUME_ID\"} \"$@\"; }; mywrapper"]
  },
  "mywrapper-resume": {
    "label": "My wrapper · resume",
    "backend": "claude",
    "directory": "~/projects/app",
    "resume": true,
    "command": ["zsh", "-ic", "function claude() { command claude --settings \"$MICROMANAGER_SETTINGS\" ${MICROMANAGER_RESUME_ID:+--resume \"$MICROMANAGER_RESUME_ID\"} \"$@\"; }; mywrapper"]
  }
}
```

Keep variable references quoted inside shell commands. The pre-rename `AGENTDESK_*` names are still exported with the same values so older wrappers keep working.

## Storage and compatibility

New installations store SQLite state in `$XDG_DATA_HOME/micromanager/state.db`, default `~/.local/share/micromanager/state.db`. Data from the pre-rename `agentdesk` directory is kept: while a workspace started by an old version is running it is used in place; the next time Micromanager starts with no workspace running, `agentdesk/` (data and config) is moved to `micromanager/` and replaced by a symlink, because Codex trusts its hook entries by their exact old path.

**Copying from the middle terminal.** A plain mouse drag selects only inside the agent pane, even if you drag across a sidebar or the agent (such as Codex) uses the mouse itself. Releasing copies the text to the tmux buffer (used by `c` task capture) and the clipboard. Your terminal's own selection, usually Shift-drag or Option-drag, works on whole screen rows and will include sidebar text; tmux cannot clip it. Use a plain drag instead, or zoom the pane first with Ctrl-Space z. Sidebars keep their own mouse handling.

The private server does not read your tmux.conf. Micromanager sets vi copy-mode keys, a 50,000-line history for new panes, and a system clipboard command when one is available (`pbcopy` on macOS; `wl-copy` on Wayland; `xclip` or `xsel` on X11), so `y` copies to both the tmux buffer (used by task capture) and the system clipboard.

The private tmux server is `tmux -L micromanager` (key table `micromanager`, session `agents`). A workspace started before the rename keeps running on `-L agentdesk` and is reused until it ends, so agents are never restarted for the rename; its panes are retagged with the new `@micromanager_*` names on the next command. Ordinary `tmux list-sessions` does not list the private server. For diagnostics: `tmux -L micromanager list-panes -s -t agents`.

Local state contains tasks, launch metadata, native conversation IDs, and a bounded last-tool summary. It does not copy full conversation histories or credentials. Deleting an archived card removes its Micromanager checklist and activity; it does not delete Claude/Codex's native conversation files.

## Development and handoff

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build
python3 tests/tmux_smoke.py
python3 tests/profiles_smoke.py
```

Integration tests create temporary, isolated tmux servers and fake provider executables. They never launch real provider conversations. See [CONTRIBUTING.md](CONTRIBUTING.md) for the workflow, and [AGENTS.md](AGENTS.md), [architecture](docs/ARCHITECTURE.md), and [handoff notes](docs/HANDOFF.md) before making changes. Report security problems privately as described in [SECURITY.md](SECURITY.md).

The initial target is macOS with one attached workspace client. Windows, multiple clients with independent layouts, automatic checklist extraction, and arbitrary provider runtimes are outside the current implementation.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
