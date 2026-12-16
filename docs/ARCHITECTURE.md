# Architecture

## Runtime

A single executable exposes public workspace commands plus internal panel/coordinator/hook modes. tmux supplies the native PTYs; Micromanager does not emulate the terminal or replace either provider's interface.

Each managed window contains a left card panel, a native agent pane, and a right task panel. Panels are independent Ratatui/Crossterm processes backed by SQLite. They poll state and render current selection, checklists, archive groups, and activity. A persistent workspace window provides the UI when no agent is active.

The session uses a private server (`tmux -L micromanager`, session `agents`; a still-running pre-rename workspace on `-L agentdesk` is detected from `$TMUX` or `has-session` and reused, and its `@agentdesk*` tags are copied to `@micromanager*`). Root keyboard bindings are copied to a session-specific table, with Ctrl-Space routing to prefix navigation/resizing. Ctrl-Q detaches the interface. Focus is read from tmux; heavy borders and ACTIVE labels are separate from per-agent yellow/green status styling.

## Data

Ctrl+click (`C-MouseDown1Pane`) runs `micromanager open-link` in the background with the pane, click position, any OSC 8 hyperlink under the pointer, and the clicked line, each escaped by tmux's `#{q:}`. It prefers the OSC 8 target; otherwise it reads the joined lines around the click with `capture-pane -J`, so a URL wrapped by the terminal opens in full from any row. Only http(s) URLs without whitespace or control characters are accepted, and the URL is passed as one argv element to `open -g` (`xdg-open` elsewhere; `MICROMANAGER_OPEN_COMMAND` overrides it for tests). Ctrl+mouse-up is swallowed so the agent never sees a stray release, and tmux's default Ctrl+drag new-pane bindings are removed. Shift+click never reaches tmux.

`agents` stores the local identity, user-facing name, profile, directory, pane/window references, archive flag, status, an optional typed command, and an optional `position` for user ordering. Cards sort by archive flag, then `COALESCE(position, id)`, so new cards go last. `tasks` stores ordered checkbox items. `groups` stores agent-group expansion; `preferences` stores widths and per-sidebar archive expansion. `activity` stores the current turn start and one bounded last-tool summary. `resume_sessions` maps an agent to its provider conversation UUID.

SQLite uses WAL and a busy timeout. Archived deletion removes associated task/group/activity/resume rows in a transaction. Restore launches a new managed pane, transfers the checklist, and removes the old archived record. Native provider history is maintained by the provider CLI.

## Launch and reconciliation

Launch profiles supply backend, argv, and an optional directory. Typed custom commands (`custom-claude`/`custom-codex`) are parsed into env pairs and argv without a shell; shell syntax is rejected. They are stored as JSON in `agents.command` so archived restore relaunches the same argv. Hook arguments are added when argv[0]'s file name is `claude` or `codex`. Direct Claude receives generated `--settings` hooks. Codex receives `--no-daemon` and merged, user-trusted hooks. Wrapper profiles (scripts or shell functions) receive the hook settings and resume UUID through quoted `MICROMANAGER_SETTINGS`/`MICROMANAGER_RESUME_ID` variables and forward them to Claude. A profile `directory` fixes the card's project; `resume` requires a saved conversation UUID.

Creation first allocates a local agent identity with blank pane references. It creates the window, applies ownership markers, and creates both panels before publishing the references. The coordinator must ignore incomplete rows.

The coordinator holds a file lock and reads successful pane snapshots. It compares pane ID, window ID, ownership marker, role, and liveness. A live owned pane can recover a previously false-archived row; a reused ID cannot revive another agent. It also repairs missing/dead sidebars and shares sidebar widths between windows. Failed snapshot commands do not constitute evidence of an exit.

## Activity and task staging

Hook commands read structured JSON from stdin. They update the state machine, turn timer, native UUID, and a sanitized summary of the latest tool. File bodies and full tool output are not persisted. A new prompt resets the timer; tool calls do not. Claude Code fires UserPromptSubmit for a message typed while a turn is still running. If the agent is busy and the bounded transcript tail shows that exact prompt enqueued (`queue-operation`) within the last 30 seconds, the event is recorded as `QueuedPrompt`, which keeps the turn's start time and current tool.

Claude Code fires no Stop hook on an Esc interrupt; it appends a `user` entry whose text starts with `[Request interrupted by user`. Hooks store the payload's `transcript_path` in `activity.transcript`. Each coordinator tick checks Working/Needs-you agents whose transcript size or mtime changed and reads a bounded tail: if the latest user/assistant entry is that marker, timestamped at or after the turn start, the agent is recorded idle with event `Interrupted`, which clears the timer and sets `activity.interrupted`. Queued delivery skips interrupted agents; the next hook event clears the flag. This reads structured provider records, not terminal output. Stop clears working state. Late tool completions do not replace a newer tool summary.

Queued tasks carry an order in `tasks.queued`. The coordinator, which holds the lock, picks the lowest-order unfinished task of each active agent whose hook status is idle. Once the agent has been idle for one second, the coordinator clears the queue entry, pastes the task with the staging path (without stealing focus), sends Enter, and records the agent as busy. A failed delivery re-queues the task. Queueing refuses Unknown agents, and restore clears the queue. A successful delivery records the task in `activity.sent_task`. The agent's next Stop hook marks that task done (only if it still belongs to the agent) and clears the reference; an `Interrupted` turn, `SessionStart` or `SessionEnd` clears it without completing the task. Stop hooks of turns the user started complete nothing.

Mouse bindings in the session key table route drags and double/triple clicks in the `agent` pane to tmux copy mode, even when the app enabled mouse reporting. Selection is therefore clipped to that pane. A drag released over a sidebar or border completes the copy in the window's agent pane. Activity writes use IMMEDIATE transactions, because a deferred read-then-write transaction fails instantly with SQLITE_BUSY under WAL when another process writes first.

Staging rechecks status and source ownership, loads sanitized text into a tmux buffer, pastes with bracketed-paste support, and focuses the source terminal. It sends no Enter. Unknown telemetry requires a separate explicit confirmation; no state is fabricated to allow staging.

## Saved Claude sessions

The application indexes local project `.jsonl` files, reading bounded head/tail slices for cwd, title/summary, and first prompt. It filters by canonical project directory and validates UUID filenames. The picker shows metadata, not a replay of the conversation.

Import mode (`claude-import`) skips the directory filter: it parses the most recent transcripts across all project folders, keeps those whose recorded cwd still exists, and uses that cwd as the agent directory. A transcript modified within two minutes triggers a y/n warning, since its original process may still be running.

A selection is passed as an argument to `claude --resume UUID`. Wrapper profiles get the same UUID through the quoted `MICROMANAGER_RESUME_ID` variable (also exported as `AGENTDESK_RESUME_ID` for older wrappers). Lifecycle hooks persist native IDs for later archived restoration. Old archives missing an ID must choose a saved conversation first. Explicit restore overrides `--continue` so it cannot silently open the latest, unrelated conversation.

## Idle cost

Every spawned process costs something, and endpoint-security tools inspect the parent binary on each spawn. So the workspace avoids polling tmux.

- **Sidebars probe tmux only when its state may have changed.** One chained `display-message` gets the active window, pane focus, window visibility and whether a client is attached. It runs when:
  - the sidebar receives input, a focus event (tmux `focus-events`) or a resize;
  - the `session-window-changed`, `client-attached` or `client-detached` hooks run `micromanager poke`, which writes a nanosecond `wake` value to `preferences`.
- **Between probes**, a sidebar checks SQLite `PRAGMA data_version` every 250 ms in-process.
  - If the version changed and `wake` changed too, it re-probes.
  - Any other database change, such as an agent hook, redraws from the cached state, and only while the sidebar is visible.
- **Visible sidebars** also redraw once a second while a Working/Needs-you timer is shown. Sidebars in hidden windows or detached sessions do nothing.
- **The coordinator** takes one `list-panes -s` snapshot per second. Reconciliation, the active window and sidebar upkeep all use it; a failed snapshot means the session is gone. It writes preferences only when a value changes, because an idle write would wake every sidebar.
- `tests/tmux_smoke.py` counts tmux invocations through a logging wrapper and allows at most 8 in 4 idle seconds.

## Sidebar layout modes

`preferences.layout` selects fixed (0, default) or auto-collapse (1). `micromanager layout toggle|auto|fixed` (bound to Ctrl-Space b) sets it and resizes every window's sidebars. In auto mode a panel resizes itself on tmux focus events: slim (`SLIM_WIDTH` = 3) when it loses focus, and on focus `sidebar_width(saved, side, window_width, true)`, which is the saved width raised to at least 32/46, capped at 45% of the window but never below the saved width. Panels 4 columns or narrower draw a strip (status dots or the open-task count), and a click there only focuses. The coordinator applies the same sizes on window switches and creates missing sidebars slim. It saves user widths only in fixed mode, so auto sizes never overwrite them. Switching to fixed restores widths before clearing the flag, so the coordinator never records a slim width.
