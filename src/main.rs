use crossterm::{
    event::{self, Event, KeyCode},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{
    prelude::*,
    widgets::{Block, Borders, Paragraph},
};
use rusqlite::{Connection, params};
use std::{env, io, process::Command, time::Duration};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
// Keep the backend outside the user's default tmux server/session list.
const SOCKET: &str = "micromanager";
// Workspaces started by versions before the rename run on this socket; they are reused
// until they end so live agents are never restarted for a rename.
const LEGACY_SOCKET: &str = "agentdesk";
fn socket_name() -> &'static str {
    static NAME: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        // Inside a managed pane, $TMUX names the server we belong to.
        if let Ok(tmux) = env::var("TMUX") {
            let socket = tmux.split(',').next().unwrap_or("");
            match std::path::Path::new(socket)
                .file_name()
                .and_then(|n| n.to_str())
            {
                Some(SOCKET) => return SOCKET,
                Some(LEGACY_SOCKET) => return LEGACY_SOCKET,
                _ => {}
            }
        }
        let running = |name: &str| {
            Command::new("tmux")
                .args(["-L", name, "has-session", "-t", "=agents"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        };
        if !running(SOCKET) && running(LEGACY_SOCKET) {
            LEGACY_SOCKET
        } else {
            SOCKET
        }
    })
}
fn tm_command() -> Command {
    let mut command = Command::new("tmux");
    command.args(["-L", socket_name()]);
    command
}
// Copy ownership tags written by pre-rename versions (@agentdesk*) to the current names.
// Old tags are left in place. Idempotent; the session flag is set last.
fn migrate_tmux_names() -> Result<()> {
    if tm(&["has-session", "-t", "=agents"]).is_err()
        || tm(&["show-options", "-v", "-t", "agents", "@micromanager"]).unwrap_or_default() == "1"
        || tm(&["show-options", "-v", "-t", "agents", "@agentdesk"]).unwrap_or_default() != "1"
    {
        return Ok(());
    }
    for line in tm(&[
        "list-windows",
        "-t",
        "agents",
        "-F",
        "#{window_id}|#{@agentdesk_agent}",
    ])?
    .lines()
    {
        if let Some((window, agent)) = line.split_once('|')
            && !agent.is_empty()
        {
            tm(&[
                "set-option",
                "-w",
                "-t",
                window,
                "@micromanager_agent",
                agent,
            ])?;
        }
    }
    for line in tm(&[
        "list-panes",
        "-s",
        "-t",
        "agents",
        "-F",
        "#{pane_id}|#{@agentdesk_role}",
    ])?
    .lines()
    {
        if let Some((pane, role)) = line.split_once('|')
            && !role.is_empty()
        {
            tm(&["set-option", "-p", "-t", pane, "@micromanager_role", role])?;
        }
    }
    tm(&["set-option", "-t", "agents", "@micromanager", "1"])?;
    Ok(())
}
// With no workspace running, move pre-rename data/config directories to their new names
// and leave a symlink, because Codex trusts hook commands by their exact (old) path.
fn migrate_directories() -> Result<()> {
    let home = env::var("HOME")?;
    let roots = [
        env::var("XDG_DATA_HOME").unwrap_or(format!("{home}/.local/share")),
        env::var("XDG_CONFIG_HOME").unwrap_or(format!("{home}/.config")),
    ];
    for root in roots {
        let legacy = std::path::Path::new(&root).join("agentdesk");
        let modern = std::path::Path::new(&root).join("micromanager");
        let is_real_dir = std::fs::symlink_metadata(&legacy).is_ok_and(|m| m.is_dir());
        if is_real_dir && !modern.exists() {
            std::fs::rename(&legacy, &modern)?;
            std::os::unix::fs::symlink(&modern, &legacy)?;
        }
    }
    Ok(())
}
fn tm(args: &[&str]) -> Result<String> {
    let o = tm_command().args(args).output()?;
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).into_owned().into());
    }
    Ok(String::from_utf8(o.stdout)?.trim().into())
}
fn tm_source(config: &str) -> Result<()> {
    let mut child = tm_command()
        .args(["source-file", "-"])
        .stdin(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    use std::io::Write;
    child
        .stdin
        .take()
        .ok_or("Missing stdin")?
        .write_all(config.as_bytes())?;
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned().into());
    }
    Ok(())
}
// Mouse events go to the app only outside the agent pane, and only when the app asked
// for them; the agent pane always gets tmux selection, clipped to the pane.
const MOUSE_TO_APP: &str =
    "#{||:#{pane_in_mode},#{&&:#{!=:#{@micromanager_role},agent},#{mouse_any_flag}}}";
// A drag that starts in the agent pane may end over a sidebar or border; tmux then
// reports the release there, so finish the copy in this window's agent pane.
const AGENT_SELECTING: &str = "#{P:#{?#{&&:#{==:#{@micromanager_role},agent},#{pane_in_mode}},1,}}";
const AGENT_PANE: &str = "#{P:#{?#{==:#{@micromanager_role},agent},#{pane_id},}}";
const MOUSE_BINDINGS: &str = r##"
bind-key -T micromanager MouseDrag1Pane if-shell -F "MOUSE_TO_APP" { send-keys -M } { copy-mode -M }
bind-key -T micromanager DoubleClick1Pane select-pane -t = \; if-shell -F "MOUSE_TO_APP" { send-keys -M } { copy-mode -H ; send-keys -X select-word ; run-shell -d 0.3 ; send-keys -X copy-pipe-and-cancel ; display-message "Copied" }
bind-key -T micromanager TripleClick1Pane select-pane -t = \; if-shell -F "MOUSE_TO_APP" { send-keys -M } { copy-mode -H ; send-keys -X select-line ; run-shell -d 0.3 ; send-keys -X copy-pipe-and-cancel ; display-message "Copied" }
bind-key -T micromanager MouseDragEnd1Pane if-shell -F "AGENT_SELECTING" { run-shell -C "send-keys -t AGENT_PANE -X copy-pipe-and-cancel" ; display-message "Copied" } { send-keys -M }
bind-key -T micromanager MouseDragEnd1Border if-shell -F "AGENT_SELECTING" { run-shell -C "send-keys -t AGENT_PANE -X copy-pipe-and-cancel" ; display-message "Copied" }
bind-key -T copy-mode-vi MouseDragEnd1Pane send-keys -X copy-pipe-and-cancel \; display-message "Copied"
bind-key -T copy-mode MouseDragEnd1Pane send-keys -X copy-pipe-and-cancel \; display-message "Copied"
"##;
// A session-local key table inherits the user's root bindings. Normal agent typing
// stays native; only modified Vim keys are intercepted by tmux.
fn install_navigation() -> Result<()> {
    if tm(&["show-options", "-v", "-t", "agents", "@micromanager"])? != "1" {
        return Err("Not an Micromanager session".into());
    }
    let bindings = tm(&["list-keys", "-T", "root"])?;
    tm_source(&bindings.replace("-T root", "-T micromanager"))
        .map_err(|_| "Could not inherit tmux bindings")?;
    // Mouse selection in the middle terminal always uses tmux copy mode, so it is
    // clipped to that pane (terminal-native selection spans the sidebars). This holds
    // even when the agent enables mouse reporting (Codex); sidebars keep their clicks.
    // Ctrl+click opens the link under the pointer in the background browser. Values are
    // passed as `--name=value` words escaped by #{q:} and validated by `open-link`.
    let exe = shell_quote(
        env::current_exe()?
            .to_str()
            .ok_or("Invalid executable path")?,
    );
    tm_source(&format!(
        "bind-key -T micromanager C-MouseDown1Pane run-shell -b \"{exe} open-link --pane=#{{pane_id}} --x=#{{mouse_x}} --y=#{{mouse_y}} --link=#{{q:mouse_hyperlink}} --line=#{{q:mouse_line}}\"\n\
         bind-key -T micromanager C-MouseUp1Pane refresh-client -S\n\
         unbind-key -q -T micromanager C-MouseDrag1Pane\n\
         unbind-key -q -T micromanager C-MouseDrag1Empty\n"
    ))
    .map_err(|e| format!("Could not install link opening: {e}"))?;
    tm_source(
        &MOUSE_BINDINGS
            .replace("MOUSE_TO_APP", MOUSE_TO_APP)
            .replace("AGENT_SELECTING", AGENT_SELECTING)
            .replace("AGENT_PANE", AGENT_PANE),
    )
    .map_err(|e| format!("Could not install mouse copy: {e}"))?;
    // Remove the old unprefixed shortcuts when updating a running workspace.
    for key in ["C-h", "C-j", "C-k", "C-l", "M-h", "M-j", "M-k", "M-l"] {
        tm(&["unbind-key", "-q", "-T", "micromanager", key])?;
    }
    tm(&["set-option", "-t", "agents", "prefix", "C-Space"])?;
    tm(&[
        "bind-key",
        "-T",
        "micromanager",
        "C-Space",
        "switch-client",
        "-T",
        "prefix",
    ])?;
    tm(&["set-option", "-t", "agents", "prefix2", "None"])?;
    tm(&["set-option", "-t", "agents", "repeat-time", "2000"])?;
    for (key, direction) in [("h", "-L"), ("j", "-D"), ("k", "-U"), ("l", "-R")] {
        tm(&["bind-key", "-T", "prefix", key, "select-pane", direction])?;
        let control = format!("C-{key}");
        tm(&[
            "bind-key",
            "-r",
            "-T",
            "prefix",
            &control,
            "resize-pane",
            direction,
            "3",
        ])?;
        tm(&[
            "bind-key",
            "-r",
            "-T",
            "prefix",
            &key.to_uppercase(),
            "resize-pane",
            direction,
            "3",
        ])?;
    }
    tm(&["bind-key", "-T", "prefix", "C-Space", "send-prefix"])?;
    let toggle = format!(
        "{} layout toggle",
        shell_quote(
            env::current_exe()?
                .to_str()
                .ok_or("Invalid executable path")?
        )
    );
    tm(&["bind-key", "-T", "prefix", "b", "run-shell", "-b", &toggle])?;
    // The server starts without the user's tmux.conf, so set up scrollback explicitly:
    // vi copy-mode keys to match the Vim-style UI, and room for long agent transcripts.
    tm(&["set-window-option", "-g", "mode-keys", "vi"])?;
    // Focus in/out wakes sidebars immediately, so they can idle between ticks.
    tm(&["set-option", "-g", "focus-events", "on"])?;
    // Sidebars of hidden windows skip redraws; switching windows pokes the shared
    // database so the newly visible ones refresh within one cheap check.
    let poke = format!(
        "run-shell -b \"{} poke\"",
        shell_quote(
            env::current_exe()?
                .to_str()
                .ok_or("Invalid executable path")?
        )
    );
    tm(&["set-hook", "-g", "session-window-changed", &poke])?;
    tm(&["set-hook", "-g", "client-attached", &poke])?;
    tm(&["set-hook", "-g", "client-detached", &poke])?;
    tm(&["set-option", "-g", "history-limit", "50000"])?;
    tm(&["bind-key", "-T", "prefix", "[", "copy-mode"])?;
    tm(&["bind-key", "-T", "prefix", "PPage", "copy-mode", "-u"])?;
    for (key, action) in [
        ("v", "begin-selection"),
        ("C-v", "rectangle-toggle"),
        ("y", "copy-pipe-and-cancel"),
    ] {
        tm(&[
            "bind-key",
            "-T",
            "copy-mode-vi",
            key,
            "send-keys",
            "-X",
            action,
        ])?;
    }
    // Copies still land in the tmux buffer used by task capture; also mirror to the clipboard.
    let available = |program: &str| find_program(program);
    if let Some(command) = clipboard_command(available, env::var_os("WAYLAND_DISPLAY").is_some()) {
        tm(&["set-option", "-s", "copy-command", command])?;
    }
    // The server is private to Micromanager, so these defaults cover current and new windows.
    for (option, value) in [
        ("pane-border-lines", "heavy"),
        ("pane-border-style", "fg=colour238"),
        ("pane-active-border-style", "fg=colour51,bg=colour23,bold"),
        ("pane-border-indicators", "both"),
        ("pane-border-status", "top"),
        (
            "pane-border-format",
            "#{?pane_active,#[fg=colour51 bold] ▶ ACTIVE ,#[fg=colour244] }#{?#{==:#{@micromanager_role},left},AGENTS,#{?#{==:#{@micromanager_role},right},TASKS,TERMINAL}} ",
        ),
    ] {
        tm(&["set-window-option", "-g", option, value])?;
    }
    tm(&["bind-key", "-T", "micromanager", "C-q", "detach-client"])?;
    tm(&["set-option", "-t", "agents", "key-table", "micromanager"])?;
    Ok(())
}
fn list_offset(selected: usize, height: u16, card: bool) -> usize {
    let visible = if card {
        height.saturating_sub(6) as usize / 4
    } else {
        height.saturating_sub(2) as usize
    };
    selected.saturating_sub(visible.max(1) - 1)
}
// Keep the archive section anchored above help while both card lists scroll.
fn left_card_layout(
    active: usize,
    archived: usize,
    selected: usize,
    height: u16,
    scroll: &mut (usize, usize),
) -> Vec<(usize, u16)> {
    let slots = height.saturating_sub(6) as usize / 4;
    if slots == 0 {
        return Vec::new();
    }
    let archived_slots = archived.min(if active == 0 {
        slots.saturating_sub(1)
    } else {
        (slots / 2).saturating_sub(1)
    });
    let active_slots = slots.saturating_sub(archived_slots + 1).min(active);
    if selected < active && active_slots > 0 {
        if selected < scroll.0 {
            scroll.0 = selected;
        }
        if selected >= scroll.0 + active_slots {
            scroll.0 = selected + 1 - active_slots;
        }
    }
    scroll.0 = scroll.0.min(active.saturating_sub(active_slots));
    if selected > active && archived_slots > 0 {
        let row = selected - active - 1;
        if row < scroll.1 {
            scroll.1 = row;
        }
        if row >= scroll.1 + archived_slots {
            scroll.1 = row + 1 - archived_slots;
        }
    }
    scroll.1 = scroll.1.min(archived.saturating_sub(archived_slots));
    let mut positions = (0..active_slots)
        .map(|i| (scroll.0 + i, 1 + (i * 4) as u16))
        .collect::<Vec<_>>();
    let archive_y = height.saturating_sub(5 + ((archived_slots + 1) * 4) as u16);
    positions.push((active, archive_y));
    positions.extend(
        (0..archived_slots).map(|i| (active + 1 + scroll.1 + i, archive_y + 4 + (i * 4) as u16)),
    );
    positions
}
fn data_dir() -> Result<std::path::PathBuf> {
    let root = env::var("XDG_DATA_HOME").unwrap_or(format!("{}/.local/share", env::var("HOME")?));
    let modern = std::path::Path::new(&root).join("micromanager");
    let legacy = std::path::Path::new(&root).join("agentdesk");
    Ok(
        if !modern.join("state.db").exists() && legacy.join("state.db").exists() {
            legacy
        } else {
            modern
        },
    )
}
fn db() -> Result<Connection> {
    let directory = data_dir()?;
    std::fs::create_dir_all(&directory)?;
    let c = Connection::open(directory.join("state.db"))?;
    c.busy_timeout(Duration::from_secs(3))?;
    c.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS agents(id INTEGER PRIMARY KEY,name TEXT,kind TEXT,path TEXT,pane TEXT,win TEXT,archived INTEGER DEFAULT 0,status TEXT DEFAULT 'unknown'); CREATE TABLE IF NOT EXISTS tasks(id INTEGER PRIMARY KEY,agent INTEGER,text TEXT,done INTEGER DEFAULT 0); CREATE TABLE IF NOT EXISTS groups(agent INTEGER PRIMARY KEY,collapsed INTEGER DEFAULT 0); CREATE TABLE IF NOT EXISTS preferences(key TEXT PRIMARY KEY,value INTEGER); CREATE TABLE IF NOT EXISTS activity(agent INTEGER PRIMARY KEY,started INTEGER,last_tool TEXT DEFAULT '',tool_id TEXT DEFAULT '',running INTEGER DEFAULT 0); CREATE TABLE IF NOT EXISTS resume_sessions(agent INTEGER PRIMARY KEY,native_id TEXT NOT NULL);")?;
    // Queue order for tasks the user explicitly queued; NULL means not queued.
    let has_queue = c
        .prepare("SELECT 1 FROM pragma_table_info('tasks') WHERE name='queued'")?
        .exists([])?;
    if !has_queue
        && let Err(error) = c.execute("ALTER TABLE tasks ADD COLUMN queued INTEGER", [])
        && !error.to_string().contains("duplicate column")
    {
        return Err(error.into());
    }
    // Provider transcript path from hook payloads, used to notice Esc interrupts.
    let has_transcript = c
        .prepare("SELECT 1 FROM pragma_table_info('activity') WHERE name='transcript'")?
        .exists([])?;
    if !has_transcript
        && let Err(error) = c.execute(
            "ALTER TABLE activity ADD COLUMN transcript TEXT DEFAULT ''",
            [],
        )
        && !error.to_string().contains("duplicate column")
    {
        return Err(error.into());
    }
    // Set when a turn ended by Esc interrupt (no Stop hook): pauses queued delivery.
    let has_interrupted = c
        .prepare("SELECT 1 FROM pragma_table_info('activity') WHERE name='interrupted'")?
        .exists([])?;
    if !has_interrupted
        && let Err(error) = c.execute(
            "ALTER TABLE activity ADD COLUMN interrupted INTEGER DEFAULT 0",
            [],
        )
        && !error.to_string().contains("duplicate column")
    {
        return Err(error.into());
    }
    // The queued task submitted for the agent's current turn; checked off when the
    // turn ends with Stop, forgotten when it is interrupted or the session ends.
    let has_sent_task = c
        .prepare("SELECT 1 FROM pragma_table_info('activity') WHERE name='sent_task'")?
        .exists([])?;
    if !has_sent_task
        && let Err(error) = c.execute("ALTER TABLE activity ADD COLUMN sent_task INTEGER", [])
        && !error.to_string().contains("duplicate column")
    {
        return Err(error.into());
    }
    // User-chosen card order; NULL sorts by creation (id).
    let has_position = c
        .prepare("SELECT 1 FROM pragma_table_info('agents') WHERE name='position'")?
        .exists([])?;
    if !has_position
        && let Err(error) = c.execute("ALTER TABLE agents ADD COLUMN position INTEGER", [])
        && !error.to_string().contains("duplicate column")
    {
        return Err(error.into());
    }
    // JSON argv/env for agents started from a manually entered command.
    let has_command = c
        .prepare("SELECT 1 FROM pragma_table_info('agents') WHERE name='command'")?
        .exists([])?;
    if !has_command
        && let Err(error) = c.execute("ALTER TABLE agents ADD COLUMN command TEXT", [])
        && !error.to_string().contains("duplicate column")
    {
        return Err(error.into());
    }
    Ok(c)
}
#[derive(Clone, Debug)]
struct LaunchProfile {
    id: String,
    label: String,
    backend: String,
    command: Vec<String>,
    // A fixed project directory: the card always opens there, without the picker.
    directory: Option<String>,
    // Ask for a saved Claude conversation and pass its UUID (requires one).
    resume: bool,
}
fn profile_file() -> Result<std::path::PathBuf> {
    let root = env::var("XDG_CONFIG_HOME").unwrap_or(format!("{}/.config", env::var("HOME")?));
    let modern = std::path::Path::new(&root).join("micromanager/profiles.json");
    let legacy = std::path::Path::new(&root).join("agentdesk/profiles.json");
    Ok(if !modern.exists() && legacy.exists() {
        legacy
    } else {
        modern
    })
}
// Show paths under the home directory as ~/..., so cards keep the project's name visible.
fn tilde(path: &str) -> String {
    match env::var("HOME") {
        Ok(home) if !home.is_empty() && home != "/" => {
            match path.strip_prefix(home.trim_end_matches('/')) {
                Some("") => "~".into(),
                Some(rest) if rest.starts_with('/') => format!("~{rest}"),
                _ => path.into(),
            }
        }
        _ => path.into(),
    }
}
fn profiles() -> Result<Vec<LaunchProfile>> {
    let mut profiles = vec![
        LaunchProfile {
            id: "claude".into(),
            label: "Claude Code".into(),
            backend: "claude".into(),
            command: vec!["claude".into()],
            directory: None,
            resume: false,
        },
        LaunchProfile {
            id: "codex".into(),
            label: "Codex".into(),
            backend: "codex".into(),
            command: vec!["codex".into()],
            directory: None,
            resume: false,
        },
    ];
    profiles.extend([
        LaunchProfile {
            id: "claude-resume".into(),
            label: "Claude · resume session".into(),
            backend: "claude".into(),
            command: vec!["claude".into(), "--resume".into()],
            directory: None,
            resume: true,
        },
        LaunchProfile {
            id: "claude-continue".into(),
            label: "Claude · continue latest".into(),
            backend: "claude".into(),
            command: vec!["claude".into(), "--continue".into()],
            directory: None,
            resume: false,
        },
        LaunchProfile {
            id: "claude-import".into(),
            label: "Claude · import session".into(),
            backend: "claude".into(),
            command: vec!["claude".into(), "--resume".into()],
            directory: None,
            resume: false,
        },
        LaunchProfile {
            id: "custom-claude".into(),
            label: "Claude · custom command".into(),
            backend: "claude".into(),
            command: vec!["claude".into()],
            directory: None,
            resume: false,
        },
        LaunchProfile {
            id: "custom-codex".into(),
            label: "Codex · custom command".into(),
            backend: "codex".into(),
            command: vec!["codex".into()],
            directory: None,
            resume: false,
        },
    ]);
    let file = profile_file()?;
    if file.exists() {
        let value: serde_json::Value = serde_json::from_slice(&std::fs::read(file)?)?;
        for (id, value) in value
            .as_object()
            .ok_or("profiles.json must contain an object of named profiles")?
        {
            if profiles.iter().any(|p| p.id == *id) {
                return Err(format!("Duplicate profile: {id}").into());
            }
            let backend = value["backend"]
                .as_str()
                .ok_or("Profile needs backend: claude or codex")?;
            if !matches!(backend, "claude" | "codex") {
                return Err("Unsupported profile backend".into());
            }
            let command = value["command"]
                .as_array()
                .ok_or("Profile command must be an array")?
                .iter()
                .map(|s| {
                    s.as_str()
                        .map(str::to_owned)
                        .ok_or("Command entries must be strings")
                })
                .collect::<std::result::Result<Vec<_>, _>>()?;
            if command.is_empty() || command[0].is_empty() {
                return Err("Profile command cannot be empty".into());
            }
            if value["resume"].as_bool() == Some(true) && backend != "claude" {
                return Err(format!("Profile {id}: resume needs backend claude").into());
            }
            profiles.push(LaunchProfile {
                id: id.clone(),
                label: value["label"].as_str().unwrap_or(id).into(),
                backend: backend.into(),
                command,
                directory: value["directory"].as_str().map(str::to_owned),
                resume: value["resume"].as_bool().unwrap_or(false),
            });
        }
    }
    Ok(profiles)
}
fn choose_profile(t: &mut Terminal<CrosstermBackend<io::Stdout>>) -> Result<Option<LaunchProfile>> {
    let profiles = profiles()?;
    let mut selected = 0;
    loop {
        t.draw(|f| {
            let lines = profiles
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    Line::styled(
                        format!("{} {}", if i == selected { "❯" } else { " " }, p.label),
                        if i == selected {
                            Style::default().fg(Color::LightCyan).bold()
                        } else {
                            Style::default().fg(Color::Gray)
                        },
                    )
                })
                .chain([
                    Line::from(""),
                    Line::from("j/k or ↑/↓ · Enter select · Esc cancel"),
                ])
                .collect::<Vec<_>>();
            f.render_widget(
                Paragraph::new(lines).block(pane_frame("Choose agent", true)),
                f.area(),
            );
        })?;
        match event::read()? {
            Event::Key(k) => match k.code {
                KeyCode::Up | KeyCode::Char('k') => selected = selected.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => {
                    selected = (selected + 1).min(profiles.len() - 1)
                }
                KeyCode::Enter => return Ok(Some(profiles[selected].clone())),
                KeyCode::Esc => return Ok(None),
                _ => {}
            },
            Event::Mouse(m)
                if matches!(
                    m.kind,
                    event::MouseEventKind::Down(event::MouseButton::Left)
                ) =>
            {
                let row = m.row.saturating_sub(1) as usize;
                if row < profiles.len() {
                    return Ok(Some(profiles[row].clone()));
                }
            }
            _ => {}
        }
    }
}
fn choose_directory(
    t: &mut Terminal<CrosstermBackend<io::Stdout>>,
    initial: &str,
) -> Result<Option<String>> {
    let mut current = std::path::PathBuf::from(initial);
    if !current.is_dir() {
        current = std::path::PathBuf::from(env::var("HOME")?);
    }
    let mut selected = 0usize;
    let mut hidden = false;
    let mut notice = String::new();
    loop {
        let mut directories = Vec::new();
        match std::fs::read_dir(&current) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir()
                        && (hidden || !entry.file_name().to_string_lossy().starts_with('.'))
                    {
                        directories.push(path);
                    }
                }
            }
            Err(e) => notice = e.to_string(),
        }
        directories.sort_by_key(|p| {
            p.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase()
        });
        selected = selected.min(directories.len());
        t.draw(|f|{
            let area=f.area();
            let mut lines=vec![Line::styled(current.display().to_string(),Style::default().fg(Color::LightCyan)),Line::from("")];
            let choices=std::iter::once("✓ Use this directory".to_string()).chain(directories.iter().map(|p|format!("▸ {}/",p.file_name().unwrap_or_default().to_string_lossy()))).collect::<Vec<_>>();
            let offset=selected.saturating_sub(area.height.saturating_sub(8) as usize);
            lines.extend(choices.iter().enumerate().skip(offset).take(area.height.saturating_sub(7) as usize).map(|(i,name)|Line::styled(format!("{} {name}",if i==selected{"❯"}else{" "}),if i==selected{Style::default().fg(Color::LightGreen).bold()}else{Style::default().fg(Color::Gray)})));
            f.render_widget(Paragraph::new(lines).block(pane_frame("Choose directory",true)),area);
            f.render_widget(Paragraph::new(format!("j/k move · l enter · h up\nEnter choose/open · p type path\n. hidden · Esc cancel {notice}")),Rect::new(1,area.height.saturating_sub(4),area.width.saturating_sub(2),3));
        })?;
        let key = match event::read()? {
            Event::Key(key) => key.code,
            Event::Mouse(mouse)
                if matches!(
                    mouse.kind,
                    event::MouseEventKind::Down(event::MouseButton::Left)
                ) =>
            {
                let offset = selected.saturating_sub(t.size()?.height.saturating_sub(8) as usize);
                selected = (offset + mouse.row.saturating_sub(3) as usize).min(directories.len());
                KeyCode::Enter
            }
            _ => continue,
        };
        match key {
            KeyCode::Char('j') | KeyCode::Down => selected = (selected + 1).min(directories.len()),
            KeyCode::Char('k') | KeyCode::Up => selected = selected.saturating_sub(1),
            KeyCode::Char('G') => selected = directories.len(),
            KeyCode::Char('g') => selected = 0,
            KeyCode::Char('h') | KeyCode::Left => {
                if let Some(parent) = current.parent() {
                    current = parent.to_path_buf();
                    selected = 0;
                    notice.clear();
                }
            }
            KeyCode::Enter if selected == 0 => {
                return Ok(Some(
                    current
                        .to_str()
                        .ok_or("Directory name is not valid UTF-8")?
                        .to_string(),
                ));
            }
            KeyCode::Enter | KeyCode::Char('l') | KeyCode::Right => {
                if selected > 0 {
                    let next = &directories[selected - 1];
                    if std::fs::read_dir(next).is_ok() {
                        current = next.clone();
                        selected = 0;
                        notice.clear();
                    } else {
                        notice = "Cannot read directory".into();
                    }
                }
            }
            KeyCode::Char('.') => {
                hidden = !hidden;
                selected = 0;
            }
            KeyCode::Char('p') => {
                let typed = ask(t, "Directory path", current.to_str().unwrap_or(""))?;
                if !typed.is_empty() {
                    let typed = if let Some(rest) = typed.strip_prefix("~/") {
                        format!("{}/{}", env::var("HOME")?, rest)
                    } else {
                        typed
                    };
                    let path = std::path::PathBuf::from(typed);
                    if path.is_dir() {
                        current = path;
                        selected = 0;
                        notice.clear();
                    } else {
                        notice = "Directory does not exist".into();
                    }
                }
            }
            KeyCode::Esc => return Ok(None),
            _ => {}
        }
    }
}
#[derive(Debug)]
struct SavedSession {
    id: String,
    title: String,
    directory: String,
    modified: std::time::SystemTime,
}
// Bound the number of transcripts parsed when browsing every project.
const IMPORT_SCAN_LIMIT: usize = 300;
// A transcript written this recently probably belongs to a still-running process.
const IMPORT_ACTIVE_WINDOW: Duration = Duration::from_secs(120);
fn valid_session_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, c)| {
            if [8, 13, 18, 23].contains(&i) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}
// With a filter, only sessions from that canonical directory (or its encoded project
// folder) match. Without one, any session whose recorded cwd still exists matches.
fn session_metadata(
    file: &std::path::Path,
    filter: Option<(&std::path::Path, &str)>,
) -> Result<Option<SavedSession>> {
    use std::io::{Read, Seek};
    let id = file.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    if !valid_session_id(id) {
        return Ok(None);
    }
    let mut stream = std::fs::File::open(file)?;
    let mut head = Vec::new();
    (&mut stream).take(65536).read_to_end(&mut head)?;
    let length = stream.metadata()?.len();
    let mut tail = Vec::new();
    if length > 65536 {
        stream.seek(std::io::SeekFrom::Start(length.saturating_sub(65536)))?;
        stream.read_to_end(&mut tail)?;
    }
    let mut cwd = None;
    let mut title = None;
    let mut first_prompt = None;
    for bytes in [&head, &tail] {
        for line in String::from_utf8_lossy(bytes).lines() {
            let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            if let Some(dir) = value["cwd"].as_str() {
                cwd = Some(std::path::PathBuf::from(dir));
            }
            if let Some(name) = value["customTitle"]
                .as_str()
                .or_else(|| value["summary"].as_str())
            {
                title = Some(short_line(name, 100));
            }
            if value["type"] == "user" && first_prompt.is_none() {
                let content = &value["message"]["content"];
                let text = content.as_str().or_else(|| {
                    content.as_array().and_then(|parts| {
                        parts.iter().find_map(|p| {
                            if p["type"] == "text" {
                                p["text"].as_str()
                            } else {
                                None
                            }
                        })
                    })
                });
                if let Some(text) = text
                    && !text.trim_start().starts_with('<')
                {
                    first_prompt = Some(short_line(text, 100));
                }
            }
        }
    }
    let cwd = cwd.map(|cwd| std::fs::canonicalize(&cwd).unwrap_or(cwd));
    let directory = match (filter, cwd) {
        (Some((expected, _)), Some(cwd)) if cwd == expected => cwd,
        (Some((expected, encoded)), None)
            if file
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
                == Some(encoded) =>
        {
            expected.to_path_buf()
        }
        (None, Some(cwd)) if cwd.is_dir() => cwd,
        _ => return Ok(None),
    };
    let Some(directory) = directory.to_str() else {
        return Ok(None);
    };
    Ok(Some(SavedSession {
        id: id.into(),
        directory: directory.into(),
        title: title
            .or(first_prompt)
            .unwrap_or_else(|| format!("Session {}", &id[..8])),
        modified: stream.metadata()?.modified()?,
    }))
}
// `None` lists sessions from every project, newest first, for importing a
// conversation that was launched outside Micromanager.
fn saved_sessions(directory: Option<&str>) -> Result<Vec<SavedSession>> {
    let expected = directory.map(std::fs::canonicalize).transpose()?;
    let encoded = expected.as_ref().map(|expected| {
        expected
            .to_string_lossy()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect::<String>()
    });
    let filter = expected.as_deref().zip(encoded.as_deref());
    let config = env::var("CLAUDE_CONFIG_DIR").unwrap_or(format!("{}/.claude", env::var("HOME")?));
    let projects = std::path::Path::new(&config).join("projects");
    let mut sessions = Vec::new();
    if !projects.exists() {
        return Ok(sessions);
    }
    let mut files = Vec::new();
    for project in std::fs::read_dir(projects)?.flatten() {
        let Ok(entries) = std::fs::read_dir(project.path()) else {
            continue;
        };
        for file in entries.flatten() {
            let path = file.path();
            if path.extension().and_then(|s| s.to_str()) == Some("jsonl") {
                let modified = file
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                files.push((modified, path));
            }
        }
    }
    files.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    if filter.is_none() {
        files.truncate(IMPORT_SCAN_LIMIT);
    }
    for (_, path) in files {
        if let Ok(Some(session)) = session_metadata(&path, filter) {
            sessions.push(session);
        }
    }
    sessions.sort_by_key(|session| std::cmp::Reverse(session.modified));
    Ok(sessions)
}
// fzf-style fuzzy match of one term: characters in order, smart case. Scores reward
// consecutive runs and word starts and penalize gaps. Returns char positions.
fn fuzzy_term(hay: &[char], term: &str) -> Option<(i64, Vec<usize>)> {
    let case_sensitive = term.chars().any(char::is_uppercase);
    let fold = |c: char| {
        if case_sensitive {
            c
        } else {
            c.to_lowercase().next().unwrap_or(c)
        }
    };
    let needle: Vec<char> = term.chars().map(fold).collect();
    if needle.is_empty() {
        return Some((0, Vec::new()));
    }
    // Forward pass finds the earliest end; backward pass the tightest start (fzf v1).
    let mut n = 0;
    let mut end = None;
    for (i, &c) in hay.iter().enumerate() {
        if fold(c) == needle[n] {
            n += 1;
            if n == needle.len() {
                end = Some(i);
                break;
            }
        }
    }
    let end = end?;
    let mut n = needle.len();
    let mut start = end;
    for i in (0..=end).rev() {
        if fold(hay[i]) == needle[n - 1] {
            n -= 1;
            if n == 0 {
                start = i;
                break;
            }
        }
    }
    let mut positions = Vec::with_capacity(needle.len());
    let mut n = 0;
    for (i, &c) in hay.iter().enumerate().take(end + 1).skip(start) {
        if n < needle.len() && fold(c) == needle[n] {
            positions.push(i);
            n += 1;
        }
    }
    let mut score = 0i64;
    let mut previous: Option<usize> = None;
    for &i in &positions {
        score += 16;
        let before = if i == 0 { None } else { Some(hay[i - 1]) };
        match before {
            None => score += 10,
            Some(b) if !b.is_alphanumeric() => score += 8,
            Some(b) if b.is_lowercase() && hay[i].is_uppercase() => score += 7,
            _ => {}
        }
        if let Some(p) = previous {
            let gap = (i - p - 1) as i64;
            score += if gap == 0 { 6 } else { -3 - (gap - 1).min(20) };
        }
        previous = Some(i);
    }
    Some((score, positions))
}
// Space-separated terms must all match, in any order, like fzf's extended mode.
fn fuzzy_match(text: &str, query: &str) -> Option<(i64, Vec<usize>)> {
    let hay: Vec<char> = text.chars().collect();
    let mut total = 0;
    let mut positions = Vec::new();
    for term in query.split_whitespace() {
        let (score, found) = fuzzy_term(&hay, term)?;
        total += score;
        positions.extend(found);
    }
    positions.sort_unstable();
    positions.dedup();
    Some((total, positions))
}
// Stable ranking: best score first; equal scores keep the original (recency) order.
fn fuzzy_filter(items: &[String], query: &str) -> Vec<(usize, Vec<usize>)> {
    let mut matched = items
        .iter()
        .enumerate()
        .filter_map(|(i, text)| fuzzy_match(text, query).map(|(score, pos)| (score, i, pos)))
        .collect::<Vec<_>>();
    if !query.trim().is_empty() {
        matched.sort_by_key(|(score, i, _)| (std::cmp::Reverse(*score), *i));
    }
    matched.into_iter().map(|(_, i, pos)| (i, pos)).collect()
}
fn choose_saved_session(
    t: &mut Terminal<CrosstermBackend<io::Stdout>>,
    directory: Option<&str>,
) -> Result<Option<SavedSession>> {
    let frame_title = if directory.is_some() {
        "Resume Claude"
    } else {
        "Import Claude session"
    };
    t.draw(|f| {
        f.render_widget(
            Paragraph::new("Loading saved conversations…").block(pane_frame(frame_title, true)),
            f.area(),
        )
    })?;
    let label = |session: &SavedSession| {
        if directory.is_some() {
            session.title.clone()
        } else {
            format!(
                "{} · {}",
                std::path::Path::new(&session.directory)
                    .file_name()
                    .and_then(|p| p.to_str())
                    .unwrap_or(&session.directory),
                session.title
            )
        }
    };
    let mut sessions = saved_sessions(directory)?;
    let mut labels: Vec<String> = sessions.iter().map(label).collect();
    let mut query = String::new();
    let mut searching = false;
    let mut filtered = fuzzy_filter(&labels, &query);
    let mut selected = 0usize;
    loop {
        t.draw(|f| {
            let area = f.area();
            let height = area.height.saturating_sub(8) as usize;
            let offset = selected.saturating_sub(height.saturating_sub(1));
            let mut lines = vec![Line::from(short_line(
                directory.unwrap_or("All projects · most recent first"),
                area.width.saturating_sub(2) as usize,
            ))];
            lines.push(if searching || !query.is_empty() {
                Line::from(vec![
                    Span::styled("/ ", Style::default().fg(Color::LightYellow).bold()),
                    Span::raw(query.clone()),
                    Span::styled(
                        if searching { "▏" } else { "" },
                        Style::default().fg(Color::LightYellow),
                    ),
                    Span::styled(
                        format!("  {}/{}", filtered.len(), sessions.len()),
                        Style::default().fg(Color::DarkGray),
                    ),
                ])
            } else {
                Line::styled(
                    format!("{} sessions · / search", sessions.len()),
                    Style::default().fg(Color::DarkGray),
                )
            });
            lines.push(Line::from(""));
            if sessions.is_empty() {
                lines.push(Line::from("No saved sessions here."));
            } else if filtered.is_empty() {
                lines.push(Line::from("No matches."));
            }
            lines.extend(filtered.iter().enumerate().skip(offset).take(height).map(
                |(row, (index, positions))| {
                    let chosen = row == selected;
                    let base = if chosen {
                        Style::default().fg(Color::LightCyan).bold()
                    } else {
                        Style::default().fg(Color::Gray)
                    };
                    let hit = base.fg(Color::LightYellow).bold();
                    let mut spans = vec![Span::styled(if chosen { "❯ " } else { "  " }, base)];
                    spans.extend(labels[*index].chars().enumerate().map(|(i, c)| {
                        Span::styled(
                            c.to_string(),
                            if positions.binary_search(&i).is_ok() {
                                hit
                            } else {
                                base
                            },
                        )
                    }));
                    Line::from(spans)
                },
            ));
            f.render_widget(
                Paragraph::new(lines).block(pane_frame(frame_title, true)),
                area,
            );
            f.render_widget(
                Paragraph::new(if searching {
                    "type to filter · ↑/↓ C-j/k move\nEnter pick · C-u clear · Esc done"
                } else {
                    "j/k move · / search · Enter pick\nr reload · Esc clear/cancel"
                }),
                Rect::new(
                    1,
                    area.height.saturating_sub(3),
                    area.width.saturating_sub(2),
                    2,
                ),
            );
        })?;
        let last = filtered.len().saturating_sub(1);
        let before = query.clone();
        match event::read()? {
            Event::Paste(text) if searching => {
                query.push_str(&text.replace(['\n', '\r'], " "));
            }
            Event::Key(key) => {
                let control = key.modifiers.contains(event::KeyModifiers::CONTROL);
                match key.code {
                    KeyCode::Enter => {
                        if let Some((index, _)) = filtered.get(selected) {
                            return Ok(Some(sessions.remove(*index)));
                        }
                    }
                    KeyCode::Down => selected = (selected + 1).min(last),
                    KeyCode::Up => selected = selected.saturating_sub(1),
                    KeyCode::Char('j' | 'n') if control => selected = (selected + 1).min(last),
                    KeyCode::Char('k' | 'p') if control => selected = selected.saturating_sub(1),
                    KeyCode::Char('u') if control => query.clear(),
                    KeyCode::Char('w') if control && searching => {
                        let trimmed = query.trim_end().len();
                        query.truncate(query[..trimmed].rfind(' ').map_or(0, |i| i + 1));
                    }
                    KeyCode::Esc if searching => searching = false,
                    KeyCode::Backspace if searching => {
                        query.pop();
                    }
                    KeyCode::Char(c) if searching && !control => query.push(c),
                    KeyCode::Esc if !query.is_empty() => query.clear(),
                    KeyCode::Esc => return Ok(None),
                    KeyCode::Char('/') => searching = true,
                    KeyCode::Char('j') => selected = (selected + 1).min(last),
                    KeyCode::Char('k') => selected = selected.saturating_sub(1),
                    KeyCode::Char('G') => selected = last,
                    KeyCode::Char('g') => selected = 0,
                    KeyCode::Char('r') => {
                        sessions = saved_sessions(directory)?;
                        labels = sessions.iter().map(label).collect();
                        filtered = fuzzy_filter(&labels, &query);
                        selected = 0;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        if query != before {
            filtered = fuzzy_filter(&labels, &query);
            selected = 0;
        }
    }
}
// A command typed by the user. It runs as an argv array, never through a shell.
#[derive(Clone, Debug, PartialEq)]
struct CustomCommand {
    env: Vec<(String, String)>,
    argv: Vec<String>,
}
impl CustomCommand {
    fn to_json(&self) -> String {
        serde_json::json!({"env": self.env, "argv": self.argv}).to_string()
    }
    fn from_json(text: &str) -> Result<Self> {
        let value: serde_json::Value = serde_json::from_str(text)?;
        let strings = |v: &serde_json::Value| {
            v.as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|s| s.as_str().map(str::to_owned))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        };
        let env = value["env"]
            .as_array()
            .map(|pairs| {
                pairs
                    .iter()
                    .filter_map(|pair| {
                        let pair = strings(pair);
                        (pair.len() == 2).then(|| (pair[0].clone(), pair[1].clone()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let argv = strings(&value["argv"]);
        if argv.is_empty() {
            return Err("Stored command is empty".into());
        }
        Ok(CustomCommand { env, argv })
    }
}
// Split a command line like a POSIX shell does for quoting only: '...', "...", and
// backslash escapes. Nothing is expanded or executed; shell syntax is refused so a
// typed `a && b` can never be mistaken for one program's arguments.
fn parse_command_line(line: &str) -> Result<CustomCommand> {
    let unsupported = |what: &str| -> Result<CustomCommand> {
        Err(format!(
            "{what} is not supported: enter one program and its arguments (no shell). Use a profile with [\"/bin/bash\", \"-ic\", ...] for shell wrappers."
        )
        .into())
    };
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                started = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => word.push(c),
                        None => return Err("Unclosed single quote".into()),
                    }
                }
            }
            '"' => {
                started = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(c @ ('"' | '\\' | '$' | '`')) => word.push(c),
                            Some('\n') => {}
                            Some(c) => {
                                word.push('\\');
                                word.push(c);
                            }
                            None => return Err("Unclosed double quote".into()),
                        },
                        Some('$') => return unsupported("Variable expansion ($)"),
                        Some('`') => return unsupported("Command substitution (`)"),
                        Some(c) => word.push(c),
                        None => return Err("Unclosed double quote".into()),
                    }
                }
            }
            '\\' => match chars.next() {
                Some('\n') => {}
                Some(c) => {
                    started = true;
                    word.push(c);
                }
                None => return Err("Trailing backslash".into()),
            },
            c if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            ';' | '|' | '&' | '<' | '>' | '(' | ')' => {
                return unsupported(&format!("Shell operator `{c}`"));
            }
            '$' => return unsupported("Variable expansion ($)"),
            '`' => return unsupported("Command substitution (`)"),
            c => {
                started = true;
                word.push(c);
            }
        }
    }
    if started {
        words.push(word);
    }
    let mut env = Vec::new();
    let mut words = words.into_iter().peekable();
    while let Some(word) = words.peek() {
        let Some((key, value)) = word.split_once('=') else {
            break;
        };
        let valid = key
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            break;
        }
        if key.starts_with("MICROMANAGER_") || key.starts_with("AGENTDESK_") {
            return Err(format!("{key} is reserved for Micromanager").into());
        }
        env.push((key.to_string(), value.to_string()));
        words.next();
    }
    let argv: Vec<String> = words.collect();
    if argv.is_empty() || argv[0].is_empty() {
        return Err("Enter a program to run".into());
    }
    Ok(CustomCommand { env, argv })
}
fn find_program(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let executable = |path: &std::path::Path| {
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if program.contains('/') {
        return executable(std::path::Path::new(program));
    }
    env::var_os("PATH").is_some_and(|paths| {
        env::split_paths(&paths).any(|directory| executable(&directory.join(program)))
    })
}
// True when argv[0] names the given CLI, directly or by path.
fn is_cli(program: &str, name: &str) -> bool {
    std::path::Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        == Some(name)
}
// Drop resume/continue flags so an exact `--resume UUID` can be appended.
fn strip_claude_resume(command: &mut Vec<String>) {
    let mut kept = Vec::with_capacity(command.len());
    let mut args = std::mem::take(command).into_iter().peekable();
    if let Some(program) = args.next() {
        kept.push(program);
    }
    while let Some(arg) = args.next() {
        if arg == "--continue" || arg == "-c" || arg.starts_with("--resume=") {
            continue;
        }
        if arg == "--resume" || arg == "-r" {
            if args.peek().is_some_and(|next| !next.starts_with('-')) {
                args.next();
            }
            continue;
        }
        kept.push(arg);
    }
    *command = kept;
}
fn kind_backend(kind: &str) -> String {
    match kind {
        "custom-claude" => "claude".into(),
        "custom-codex" => "codex".into(),
        _ => profiles()
            .ok()
            .and_then(|all| all.into_iter().find(|p| p.id == kind))
            .map(|p| p.backend)
            .unwrap_or_default(),
    }
}
fn add(c: &Connection, kind: &str, path: &str, name: &str) -> Result<()> {
    add_with_resume(c, kind, path, name, None)
}
fn add_with_resume(
    c: &Connection,
    kind: &str,
    path: &str,
    name: &str,
    resume_id: Option<&str>,
) -> Result<()> {
    launch_agent(c, kind, path, name, resume_id, None)
}
fn launch_agent(
    c: &Connection,
    kind: &str,
    path: &str,
    name: &str,
    resume_id: Option<&str>,
    custom: Option<&CustomCommand>,
) -> Result<()> {
    if tm(&["show-options", "-v", "-t", "agents", "@micromanager"])? != "1" {
        return Err("Start the managed workspace with micromanager first".into());
    }
    let is_custom = kind.starts_with("custom-");
    let mut profile = match custom {
        Some(custom) if is_custom => {
            if !find_program(&custom.argv[0]) {
                return Err(format!("Program not found: {}", custom.argv[0]).into());
            }
            LaunchProfile {
                id: kind.into(),
                label: kind.into(),
                backend: kind_backend(kind),
                command: custom.argv.clone(),
                directory: None,
                resume: false,
            }
        }
        _ if is_custom => return Err("A custom launch needs a command".into()),
        _ => profiles()?
            .into_iter()
            .find(|p| p.id == kind)
            .ok_or_else(|| format!("Unknown launch profile: {kind}"))?,
    };
    let direct_claude = profile.backend == "claude" && is_cli(&profile.command[0], "claude");
    if resume_id.is_some() && direct_claude {
        strip_claude_resume(&mut profile.command);
    }
    let requires_resume = profile.resume || kind == "claude-import";
    if requires_resume && !resume_id.is_some_and(valid_session_id) {
        return Err(
            "Choose a saved conversation first; explicit resume requires a valid session UUID"
                .into(),
        );
    }
    // A profile with a fixed project directory always opens there.
    let path = profile.directory.as_deref().unwrap_or(path);
    let expanded = if path == "~" {
        env::var("HOME")?
    } else if let Some(rest) = path.strip_prefix("~/") {
        format!("{}/{}", env::var("HOME")?, rest)
    } else {
        path.to_string()
    };
    let path = std::fs::canonicalize(expanded)?;
    if name.trim().is_empty() {
        return Err("Name cannot be empty".into());
    }
    if !path.is_dir() {
        return Err("Project must be a directory".into());
    }
    c.execute(
        "INSERT INTO agents(name,kind,path,pane,win,command) VALUES(?,?,?,'','',?)",
        params![
            name,
            kind,
            path.to_str(),
            custom.filter(|_| is_custom).map(CustomCommand::to_json)
        ],
    )?;
    let agent_id = c.last_insert_rowid();
    let id_string = agent_id.to_string();
    if let Some(native_id) = resume_id {
        c.execute(
            "INSERT INTO resume_sessions VALUES(?,?)",
            params![agent_id, native_id],
        )?;
    }
    let settings = hook_settings()?;
    if profile.backend == "codex" {
        install_codex_hooks()?;
    }
    let settings_string = serde_json::to_string(&settings)?;
    let mut launch = vec![
        "new-window",
        "-d",
        "-P",
        "-F",
        "#{window_id} #{pane_id}",
        "-t",
        "agents:",
        "-n",
        name,
        "-c",
        path.to_str().ok_or("Invalid path")?,
        "-e",
    ];
    let managed_env = format!("MICROMANAGER_AGENT_ID={id_string}");
    launch.push(&managed_env);
    let settings_env = format!("MICROMANAGER_SETTINGS={settings_string}");
    launch.extend(["-e", &settings_env]);
    let resume_env = format!("MICROMANAGER_RESUME_ID={}", resume_id.unwrap_or(""));
    launch.extend(["-e", &resume_env]);
    // Pre-rename names, still exported for user profiles and wrapper scripts that read them.
    let legacy_env = [
        format!("AGENTDESK_AGENT_ID={id_string}"),
        format!("AGENTDESK_SETTINGS={settings_string}"),
        format!("AGENTDESK_RESUME_ID={}", resume_id.unwrap_or("")),
    ];
    for value in &legacy_env {
        launch.extend(["-e", value]);
    }
    let custom_env = custom
        .filter(|_| is_custom)
        .map(|custom| {
            custom
                .env
                .iter()
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    for pair in &custom_env {
        launch.extend(["-e", pair]);
    }
    launch.extend(profile.command.iter().map(String::as_str));
    if direct_claude && let Some(id) = resume_id {
        launch.extend(["--resume", id]);
    }
    if profile.backend == "codex"
        && is_cli(&profile.command[0], "codex")
        && !profile.command.iter().any(|arg| arg == "--no-daemon")
    {
        launch.push("--no-daemon");
    }
    if direct_claude {
        launch.extend(["--settings", &settings_string]);
    }
    let created = tm(&launch);
    if created.is_err() {
        c.execute("DELETE FROM agents WHERE id=?", [agent_id])?;
    }
    let out = created?;

    let parts: Vec<_> = out.split_whitespace().collect();
    let win = parts[0];
    let pane = parts[1];
    tm(&["set-option", "-w", "-t", win, "automatic-rename", "off"])?;
    tm(&["set-option", "-w", "-t", win, "remain-on-exit", "on"])?;

    let exe = env::current_exe()?;
    tm(&[
        "set-option",
        "-w",
        "-t",
        win,
        "@micromanager_agent",
        &id_string,
    ])?;
    tm(&[
        "set-option",
        "-p",
        "-t",
        pane,
        "@micromanager_role",
        "agent",
    ])?;
    for (side, size) in [("left", "22"), ("right", "36")] {
        let mut args = vec![
            "split-window",
            "-P",
            "-F",
            "#{pane_id}",
            "-h",
            "-d",
            "-t",
            pane,
            "-l",
            size,
        ];
        if side == "left" {
            args.push("-b")
        }
        args.push(exe.to_str().ok_or("Invalid executable path")?);
        args.push("panel");
        args.push(side);
        let sidebar = tm(&args)?;
        tm(&[
            "set-option",
            "-p",
            "-t",
            &sidebar,
            "@micromanager_role",
            side,
        ])?;
    }
    // Publish only after ownership and both sidebar panes are ready.
    c.execute("UPDATE agents SET pane=?,win=?,archived=0,status=CASE WHEN status='exited' THEN 'unknown' ELSE status END WHERE id=?",params![pane,win,agent_id])?;
    tm(&["select-window", "-t", win])?;
    tm(&["select-pane", "-t", pane])?;
    Ok(())
}
fn pane_frame(title: &str, focused: bool) -> Block<'_> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(if focused {
            ratatui::widgets::BorderType::Thick
        } else {
            ratatui::widgets::BorderType::Plain
        })
        .border_style(if focused {
            Style::default().fg(Color::LightCyan).bold()
        } else {
            Style::default().fg(Color::DarkGray)
        })
        .title(title)
}
fn panel(c: &Connection, side: &str) -> Result<()> {
    crossterm::style::force_color_output(true);
    enable_raw_mode()?;
    execute!(
        io::stdout(),
        EnterAlternateScreen,
        event::EnableMouseCapture,
        event::EnableFocusChange
    )?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let result = (|| -> Result<()> {
        let mut selected = 0usize;
        let mut collapsed = std::collections::HashSet::new();
        {
            let mut q = c.prepare("SELECT agent FROM groups WHERE collapsed=1")?;
            for id in q.query_map([], |r| r.get::<_, i64>(0))? {
                collapsed.insert(id?);
            }
        }
        let mut last_active = String::new();
        let mut notice = String::new();
        let mut pending_g = false;
        // Left-pane card filter: `filter` persists after typing ends until cleared.
        let mut filter = String::new();
        let mut filtering = false;
        let mut card_scroll = (0usize, 0usize);
        // Idle cost control: one tmux call per tick, and DB reads + redraw only when the
        // tmux state, the database (data_version), the visible timer second, or input changed.
        let own_pane = env::var("TMUX_PANE").unwrap_or_default();
        let mut last_seen = String::new();
        let mut redraw = true;
        let mut timed = false;
        // tmux state is probed only when it may have changed: on input/focus/resize
        // events, or when a tmux hook pokes the database (window switch, attach,
        // detach). Ordinary database changes (agent hooks) redraw from the cached state.
        let mut state = String::new();
        let mut probe_needed = true;
        let wake = |c: &Connection| -> String {
            c.query_row(
                "SELECT CAST(value AS TEXT) FROM preferences WHERE key='wake'",
                [],
                |r| r.get::<_, String>(0),
            )
            .unwrap_or_default()
        };
        let mut last_wake = wake(c);
        loop {
            let mut probe = vec!["display-message", "-p", "-t", "agents", "#{window_id}"];
            if !own_pane.is_empty() {
                probe.extend([
                    ";",
                    "display-message",
                    "-p",
                    "-t",
                    &own_pane,
                    "#{pane_active} #{window_active} #{session_attached}",
                ]);
            }
            if probe_needed {
                state = tm(&probe).unwrap_or_default();
                probe_needed = false;
            }
            let mut state_lines = state.lines();
            let active = state_lines.next().unwrap_or("").to_string();
            let flags: Vec<&str> = state_lines
                .next()
                .unwrap_or("")
                .split_whitespace()
                .collect();
            let focused = flags.first() == Some(&"1");
            let visible = own_pane.is_empty()
                || (flags.get(1) == Some(&"1") && flags.get(2).is_some_and(|n| *n != "0"));
            let version: i64 = c.query_row("PRAGMA data_version", [], |r| r.get(0))?;
            let fingerprint = format!("{state}|{version}|{}", if timed { unix_now() } else { 0 });
            if !redraw && (fingerprint == last_seen || !visible) {
                // Wait up to 1s for input; while visible, a database change (cheap
                // in-process check, no subprocess) wakes the panel within 250ms.
                for _ in 0..4 {
                    if event::poll(Duration::from_millis(250))? {
                        redraw = true;
                        probe_needed = true;
                        break;
                    }
                    if c.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))? != version {
                        let now_wake = wake(c);
                        if now_wake != last_wake {
                            last_wake = now_wake;
                            probe_needed = true;
                        }
                        // Hidden panels skip the redraw; a poke re-probes visibility.
                        redraw = visible;
                        break;
                    }
                }
                continue;
            }
            last_seen = fingerprint;
            redraw = false;
            let auto_layout = layout_auto(c);
            let mut s = c.prepare(
                "SELECT id,name,kind,pane,win,archived,status,path FROM agents ORDER BY archived,COALESCE(position,id),id",
            )?;
            let agents = s
                .query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, bool>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, String>(7)?,
                    ))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            timed = agents.iter().any(|a| a.6 == "busy" || a.6 == "waiting");
            let active_changed = active != last_active;
            if active_changed {
                for a in &agents {
                    if a.4 == active && !a.5 {
                        collapsed.remove(&a.0);
                        c.execute("INSERT OR REPLACE INTO groups VALUES(?,0)", [a.0])?;
                    }
                }
                last_active = active;
            }
            let archive_key = format!("archive-{side}");
            let archive_open: bool = c
                .query_row(
                    "SELECT value FROM preferences WHERE key=?",
                    [&archive_key],
                    |r| r.get(0),
                )
                .unwrap_or(false);
            let archived_count = agents.iter().filter(|a| a.5).count();
            let mut archive_row = None;
            let mut left_agents: Vec<Option<usize>> = Vec::new();
            let mut headers = Vec::new();
            let mut rows = Vec::new();
            let mut tasks = Vec::new();
            for (agent_index, a) in agents.iter().enumerate() {
                if a.5 && archive_row.is_none() {
                    archive_row = Some(rows.len());
                    rows.push(format!(
                        "{} Archived ({archived_count})",
                        if archive_open { "▾" } else { "▸" }
                    ));
                    if side == "left" {
                        left_agents.push(None);
                    } else {
                        headers.push((rows.len() - 1, -1));
                    }
                }
                let left_filter = side == "left" && !filter.trim().is_empty();
                if a.5 && !archive_open && !left_filter {
                    continue;
                }
                if left_filter
                    && fuzzy_match(&format!("{} {} {}", a.1, a.2, a.7), &filter).is_none()
                {
                    continue;
                }
                if side == "left" {
                    left_agents.push(Some(agent_index));
                    rows.push(format!(
                        "{}{} · {} [{}]",
                        if a.5 { "[archived] " } else { "" },
                        a.1,
                        a.2,
                        a.6
                    ));
                } else {
                    headers.push((rows.len(), a.0));
                    rows.push(format!(
                        "{} {}{}",
                        if collapsed.contains(&a.0) {
                            "▸"
                        } else {
                            "▾"
                        },
                        if a.5 { "Archived · " } else { "" },
                        a.1
                    ));
                    if collapsed.contains(&a.0) {
                        continue;
                    }
                    let mut q = c.prepare(
                        "SELECT id,text,done,CASE WHEN queued IS NULL OR done=1 THEN 0 ELSE \
                         (SELECT COUNT(*) FROM tasks o WHERE o.agent=t.agent AND o.done=0 AND o.queued IS NOT NULL AND o.queued<=t.queued) END, \
                         t.done=0 AND EXISTS(SELECT 1 FROM activity v WHERE v.agent=t.agent AND v.sent_task=t.id) \
                         FROM tasks t WHERE agent=? ORDER BY id",
                    )?;
                    for t in q.query_map([a.0], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, bool>(2)?,
                            r.get::<_, i64>(3)?,
                            r.get::<_, bool>(4)?,
                        ))
                    })? {
                        let t = t?;
                        tasks.push((rows.len(), t.0));
                        rows.push(format!(
                            "  [{}] {}{}",
                            if t.2 { "x" } else { " " },
                            if t.4 {
                                "▶ ".to_string()
                            } else if t.3 > 0 {
                                format!("⏵{} ", t.3)
                            } else {
                                String::new()
                            },
                            t.1
                        ));
                    }
                }
            }
            if archive_row.is_none() {
                archive_row = Some(rows.len());
                rows.push("▸ Archived (0)".into());
                if side == "left" {
                    left_agents.push(None);
                } else {
                    headers.push((rows.len() - 1, -1));
                }
            }
            if active_changed
                && let Some((index, agent)) = agents
                    .iter()
                    .enumerate()
                    .find(|(_, a)| a.4 == last_active && !a.5)
            {
                if side == "left" {
                    if let Some(row) = left_agents.iter().position(|i| *i == Some(index)) {
                        selected = row;
                    }
                } else if let Some((row, _)) = headers.iter().find(|(_, id)| *id == agent.0) {
                    selected = *row;
                }
            }
            selected = selected.min(rows.len().saturating_sub(1));
            let chosen_agent = left_agents
                .get(selected)
                .and_then(|index| index.and_then(|index| agents.get(index)));
            let archive_index = archive_row.unwrap_or(0);
            let left_positions = left_card_layout(
                archive_index,
                left_agents.len().saturating_sub(archive_index + 1),
                selected,
                terminal.size()?.height,
                &mut card_scroll,
            );
            // Slim strip contents: status dots (left) or the open-task count (right).
            let slim_agents: Vec<(bool, Color)> = agents
                .iter()
                .filter(|a| !a.5)
                .map(|a| (a.4 == last_active, status_color(&a.6, false)))
                .collect();
            let slim_open: i64 = agents
                .iter()
                .find(|a| a.4 == last_active && !a.5)
                .and_then(|a| {
                    c.query_row(
                        "SELECT COUNT(*) FROM tasks WHERE agent=? AND done=0",
                        [a.0],
                        |r| r.get(0),
                    )
                    .ok()
                })
                .unwrap_or(0);
            terminal.draw(|f| {
                if f.area().width <= 4 {
                    let lines = if side == "left" {
                        slim_agents
                            .iter()
                            .map(|(current, color)| {
                                Line::from(vec![
                                    Span::styled(
                                        if *current { "▸" } else { " " },
                                        Style::default().fg(Color::White).bold(),
                                    ),
                                    Span::styled("●", Style::default().fg(*color)),
                                ])
                            })
                            .collect::<Vec<_>>()
                    } else {
                        vec![
                            Line::styled(" ≡", Style::default().fg(Color::LightCyan).bold()),
                            Line::styled(
                                format!("{slim_open:>2}"),
                                Style::default().fg(Color::Yellow).bold(),
                            ),
                        ]
                    };
                    f.render_widget(
                        Paragraph::new(lines).style(Style::default().bg(if focused {
                            Color::Rgb(35, 45, 65)
                        } else {
                            Color::Reset
                        })),
                        f.area(),
                    );
                    return;
                }
                let text = rows
                    .iter()
                    .enumerate()
                    .map(|(i, r)| {
                        Line::styled(
                            r.clone(),
                            if i == selected {
                                Style::default().bg(Color::DarkGray)
                            } else {
                                Style::default()
                            },
                        )
                    })
                    .collect::<Vec<_>>();
                if side == "right" {
                    f.render_widget(
                        Paragraph::new(text)
                            .scroll((list_offset(selected, f.area().height, false) as u16, 0))
                            .block(pane_frame(
                                if side == "left" {
                                    "Agents · n new · r rename"
                                } else {
                                    "Tasks · a Add · r Stage · q Queue"
                                },
                                focused,
                            )),
                        f.area(),
                    );
                }
                if side == "left" {
                    let area = f.area();
                    f.render_widget(
                        pane_frame(
                            &if filtering || !filter.is_empty() {
                                format!(
                                    "/{}{} {}",
                                    filter,
                                    if filtering { "▏" } else { "" },
                                    left_agents.iter().filter(|a| a.is_some()).count()
                                )
                            } else {
                                "Agents · j/k select".to_string()
                            },
                            focused,
                        )
                        .title_bottom(Line::styled(
                            "+ New [n] · ^Q Exit",
                            Style::default().fg(Color::LightGreen).bold(),
                        )),
                        area,
                    );
                    for &(index, y) in &left_positions {
                        let agent_index = &left_agents[index];
                        let Some(agent_index) = agent_index else {
                            let style = Style::default()
                                .fg(Color::Magenta)
                                .bg(if index == selected && focused {
                                    Color::Rgb(35, 45, 65)
                                } else {
                                    Color::Rgb(24, 24, 35)
                                })
                                .add_modifier(Modifier::BOLD);
                            f.render_widget(
                                Paragraph::new(if archive_open {
                                    "h collapse · s restore"
                                } else {
                                    "Enter to expand"
                                })
                                .block(
                                    Block::default()
                                        .borders(Borders::ALL)
                                        .border_type(ratatui::widgets::BorderType::Rounded)
                                        .title(rows[index].clone())
                                        .border_style(style),
                                )
                                .style(style),
                                Rect::new(area.x + 1, y, area.width.saturating_sub(2), 4),
                            );
                            continue;
                        };
                        let a = &agents[*agent_index];
                        let color = status_color(&a.6, a.5);
                        let style = if index == selected && focused {
                            Style::default()
                                .fg(color)
                                .bg(Color::Rgb(35, 45, 65))
                                .add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(color).bg(if a.5 {
                                Color::Rgb(24, 24, 35)
                            } else {
                                match a.6.as_str() {
                                    "busy" => Color::Rgb(42, 35, 12),
                                    "idle" => Color::Rgb(12, 35, 25),
                                    "waiting" => Color::Rgb(45, 28, 10),
                                    _ => Color::Rgb(20, 25, 40),
                                }
                            })
                        };
                        let (started, tool, running, interrupted): (Option<i64>, String, bool, bool) = c
                            .query_row(
                                "SELECT started,last_tool,running,interrupted FROM activity WHERE agent=?",
                                [a.0],
                                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                            )
                            .unwrap_or((None, String::new(), false, false));
                        let label = if a.5 {
                            "Archived".to_string()
                        } else {
                            match a.6.as_str() {
                                "busy" => format!("Working {}", elapsed(started, unix_now())),
                                "idle" if interrupted => "Interrupted".into(),
                                "idle" => "Free".into(),
                                "waiting" => format!("Needs you {}", elapsed(started, unix_now())),
                                _ => "Status unknown".into(),
                            }
                        };
                        // Codex reports its first event only once a prompt is sent, and skips
                        // hooks until they are trusted in /hooks.
                        let never_reported = !a.5
                            && a.6 == "unknown"
                            && kind_backend(&a.2) == "codex"
                            && started.is_none()
                            && tool.is_empty();
                        let detail = if never_reported {
                            "No hook yet: prompt, or /hooks".to_string()
                        } else if !a.5 && matches!(a.6.as_str(), "busy" | "waiting") {
                            if tool.is_empty() {
                                "Thinking…".to_string()
                            } else {
                                format!("{} {}", if running { "▶" } else { "Last:" }, tool)
                            }
                        } else {
                            tilde(&a.7)
                        };
                        let content = vec![
                            Line::styled(format!("● {label}"), Style::default().fg(color).bold()),
                            Line::from(short_line(&detail, area.width.saturating_sub(4) as usize)),
                        ];
                        f.render_widget(
                            Paragraph::new(content).style(style).block(
                                Block::default()
                                    .borders(Borders::ALL)
                                    .border_type(ratatui::widgets::BorderType::Rounded)
                                    .title(format!(
                                        "{}{}",
                                        if a.4 == last_active && !a.5 {
                                            "▸ "
                                        } else {
                                            ""
                                        },
                                        a.1
                                    ))
                                    .title_bottom(Line::styled(
                                        if a.2.starts_with("claude-") {
                                            "claude".to_string()
                                        } else if let Some(backend) = a.2.strip_prefix("custom-") {
                                            format!("{backend} · custom")
                                        } else {
                                            a.2.clone()
                                        },
                                        Style::default().fg(
                                            if a.2 == "claude"
                                                || a.2.starts_with("claude-")
                                                || a.2 == "custom-claude"
                                            {
                                                Color::LightMagenta
                                            } else {
                                                Color::LightCyan
                                            },
                                        ),
                                    ))
                                    .border_style(style),
                            ),
                            Rect::new(area.x + 1, y, area.width.saturating_sub(2), 4),
                        );
                    }
                }
                if side == "left" {
                    let area = f.area();
                    f.render_widget(
                        Paragraph::new(vec![
                            Line::styled("n New · / Find", Style::default().fg(Color::LightGreen)),
                            Line::styled(
                                "r Rename · d Delete",
                                Style::default().fg(Color::LightMagenta),
                            ),
                            Line::styled(
                                "s Restore · J/K Move",
                                Style::default().fg(Color::Yellow),
                            ),
                            Line::styled("^Space h/l · b Slim", Style::default().fg(Color::LightCyan)),
                        ]),
                        Rect::new(
                            1,
                            area.height.saturating_sub(5),
                            area.width.saturating_sub(2),
                            4,
                        ),
                    );
                }
                if !notice.is_empty() {
                    let area = f.area();
                    f.render_widget(
                        Paragraph::new(notice.clone()),
                        Rect::new(
                            1,
                            area.height.saturating_sub(1),
                            area.width.saturating_sub(2),
                            1,
                        ),
                    );
                }
            })?;
            if event::poll(Duration::ZERO)? {
                redraw = true;
                probe_needed = true;
                let input = event::read()?;
                let code = match input {
                    Event::FocusGained | Event::FocusLost
                        if auto_layout && !own_pane.is_empty() =>
                    {
                        let window_width =
                            tm(&["display-message", "-p", "-t", &own_pane, "#{window_width}"])
                                .ok()
                                .and_then(|w| w.parse().ok())
                                .unwrap_or(0);
                        let expanded = matches!(input, Event::FocusGained);
                        let width =
                            sidebar_width(saved_width(c, side), side, window_width, expanded);
                        let _ = tm(&["resize-pane", "-t", &own_pane, "-x", &width.to_string()]);
                        None
                    }
                    // A click on the slim strip only focuses it (which expands it).
                    Event::Mouse(_) if terminal.size()?.width <= 4 => None,
                    Event::Mouse(m)
                        if matches!(
                            m.kind,
                            event::MouseEventKind::Down(event::MouseButton::Left)
                        ) =>
                    {
                        let height = terminal.size()?.height;
                        if side == "left" && m.row == height.saturating_sub(1) {
                            Some(KeyCode::Char('n'))
                        } else {
                            if side == "left" {
                                if let Some(&(index, _)) = left_positions
                                    .iter()
                                    .find(|(_, y)| m.row >= *y && m.row < y.saturating_add(4))
                                {
                                    selected = index;
                                    Some(KeyCode::Enter)
                                } else {
                                    None
                                }
                            } else {
                                let offset = list_offset(selected, height, false);
                                selected = (offset + m.row.saturating_sub(1) as usize)
                                    .min(rows.len().saturating_sub(1));
                                Some(KeyCode::Char(' '))
                            }
                        }
                    }
                    Event::Mouse(m) if m.kind == event::MouseEventKind::ScrollDown => {
                        Some(KeyCode::Down)
                    }
                    Event::Mouse(m) if m.kind == event::MouseEventKind::ScrollUp => {
                        Some(KeyCode::Up)
                    }
                    Event::Key(k)
                        if k.modifiers.contains(event::KeyModifiers::CONTROL)
                            && k.code == KeyCode::Char('q') =>
                    {
                        tm(&["detach-client"])?;
                        None
                    }
                    Event::Key(k) if side == "left" && filtering => {
                        let control = k.modifiers.contains(event::KeyModifiers::CONTROL);
                        let before = filter.clone();
                        match k.code {
                            KeyCode::Esc => filtering = false,
                            KeyCode::Enter => {
                                filtering = false;
                                match chosen_agent {
                                    Some(a) if !a.5 => {
                                        filter.clear();
                                        tm(&["select-window", "-t", &a.4])?;
                                        tm(&["select-pane", "-t", &a.3])?;
                                    }
                                    Some(_) => notice = "Archived · s restores agent".into(),
                                    None => {}
                                }
                            }
                            KeyCode::Down => {
                                selected = (selected + 1).min(rows.len().saturating_sub(1))
                            }
                            KeyCode::Up => selected = selected.saturating_sub(1),
                            KeyCode::Char('j' | 'n') if control => {
                                selected = (selected + 1).min(rows.len().saturating_sub(1))
                            }
                            KeyCode::Char('k' | 'p') if control => {
                                selected = selected.saturating_sub(1)
                            }
                            KeyCode::Char('u') if control => filter.clear(),
                            KeyCode::Backspace => {
                                filter.pop();
                            }
                            KeyCode::Char(ch) if !control => filter.push(ch),
                            _ => {}
                        }
                        if filter != before {
                            // Land on the first matching card (row 0 is the first card).
                            selected = 0;
                        }
                        None
                    }
                    Event::Paste(text) if side == "left" && filtering => {
                        filter.push_str(&text.replace(['\n', '\r'], " "));
                        selected = 0;
                        None
                    }
                    // List shortcuts are plain letters: a Ctrl/Alt chord that reaches the
                    // sidebar (e.g. Ctrl-h from a tmux resize) must not act as `h`.
                    Event::Key(k)
                        if matches!(k.code, KeyCode::Char(_))
                            && k.modifiers.intersects(
                                event::KeyModifiers::CONTROL | event::KeyModifiers::ALT,
                            ) =>
                    {
                        None
                    }
                    Event::Key(k) => Some(k.code),
                    _ => None,
                };
                if let Some(code) = code {
                    if code != KeyCode::Char('g') {
                        pending_g = false;
                    }
                    if archive_row == Some(selected)
                        && matches!(code, KeyCode::Enter | KeyCode::Char(' ' | 'h' | 'l'))
                    {
                        let open = match code {
                            KeyCode::Char('h') => false,
                            KeyCode::Char('l') => true,
                            _ => !archive_open,
                        };
                        c.execute(
                            "INSERT OR REPLACE INTO preferences VALUES(?,?)",
                            params![archive_key, open],
                        )?;
                        continue;
                    }
                    match code {
                        KeyCode::Char('q') if side == "left" => {
                            tm(&["detach-client"])?;
                        }
                        KeyCode::Char('/') if side == "left" => {
                            filtering = true;
                        }
                        KeyCode::Esc if side == "left" && !filter.is_empty() => {
                            filter.clear();
                        }
                        KeyCode::Char('J' | 'K') if side == "left" => {
                            if !filter.is_empty() {
                                notice = "Clear the filter (Esc) to reorder".into();
                                continue;
                            }
                            if let Some(a) = chosen_agent {
                                let delta = if code == KeyCode::Char('J') { 1 } else { -1 };
                                if move_agent(c, a.0, delta)? {
                                    selected = (selected as i64 + delta) as usize;
                                }
                            }
                        }
                        KeyCode::Char('q') if side == "right" => {
                            let Some(t) = tasks.iter().find(|t| t.0 == selected) else {
                                notice = "Select a task first (j/k)".into();
                                continue;
                            };
                            let (queued, name): (Option<i64>, String) = c.query_row(
                                "SELECT t.queued,a.name FROM tasks t JOIN agents a ON a.id=t.agent WHERE t.id=?",
                                [t.1],
                                |r| Ok((r.get(0)?, r.get(1)?)),
                            )?;
                            if queued.is_some() {
                                if confirm(&mut terminal, "Remove this task from the queue?")? {
                                    queue_task(c, t.1, false)?;
                                    notice = "Removed from queue".into();
                                }
                                continue;
                            }
                            if !confirm(
                                &mut terminal,
                                &format!(
                                    "Queue this task for {name}? When its current turn ends (or right away if it is Free), Micromanager pastes the task and presses Enter to submit it. Queued tasks go one per turn, in order."
                                ),
                            )? {
                                notice = "Queue cancelled".into();
                                continue;
                            }
                            notice = match queue_task(c, t.1, true) {
                                Ok(()) => "Queued: sends when the turn ends".into(),
                                Err(e) => e.to_string(),
                            };
                        }
                        KeyCode::Char('d') | KeyCode::Delete if side == "left" => {
                            if let Some(a) = chosen_agent
                                && a.5
                            {
                                if confirm(&mut terminal, "Delete archived session and its tasks?")?
                                {
                                    match delete_archived(c, a.0) {
                                        Ok(()) => {
                                            collapsed.remove(&a.0);
                                            notice = "Archived session deleted".into();
                                            let owned = tm(&[
                                                "show-options",
                                                "-w",
                                                "-v",
                                                "-t",
                                                &a.4,
                                                "@micromanager_agent",
                                            ])
                                            .ok()
                                                == Some(a.0.to_string());
                                            let dead = tm(&[
                                                "display-message",
                                                "-p",
                                                "-t",
                                                &a.3,
                                                "#{pane_dead}",
                                            ])
                                            .ok()
                                                == Some("1".into());
                                            if owned && dead {
                                                let _ = tm(&["kill-window", "-t", &a.4]);
                                            }
                                        }
                                        Err(error) => notice = error.to_string(),
                                    }
                                }
                                continue;
                            }
                            if chosen_agent.is_none() {
                                notice = "Select an agent card first".into();
                                continue;
                            }
                            if let Some(a) = chosen_agent
                                && !a.5
                                && confirm(
                                    &mut terminal,
                                    "Stop this agent and move it to Archived?",
                                )?
                            {
                                tm(&["kill-pane", "-t", &a.3])?;
                                c.execute(
                                    "UPDATE agents SET archived=1,status='exited' WHERE id=?",
                                    [a.0],
                                )?;
                                c.execute("INSERT OR REPLACE INTO groups VALUES(?,1)", [a.0])?;
                            }
                        }
                        KeyCode::Char('s') if side == "left" => {
                            if let Some(a) = chosen_agent
                                && a.5
                            {
                                let backend = kind_backend(&a.2);
                                let stored: Option<String> = c
                                    .query_row(
                                        "SELECT native_id FROM resume_sessions WHERE agent=?",
                                        [a.0],
                                        |r| r.get(0),
                                    )
                                    .ok();
                                let native = if backend == "claude"
                                    && stored.is_none()
                                    && !a.2.starts_with("custom-")
                                {
                                    match choose_saved_session(&mut terminal, Some(&a.7)) {
                                        Ok(Some(session)) => Some(session.id),
                                        Ok(None) => continue,
                                        Err(error) => {
                                            notice = error.to_string();
                                            continue;
                                        }
                                    }
                                } else {
                                    stored
                                };
                                let exe = env::current_exe()?;
                                let mut command = Command::new(exe);
                                command.args(["restore", &a.0.to_string()]);
                                if let Some(native) = native {
                                    command.arg(native);
                                }
                                let output = command.output()?;
                                if !output.status.success() {
                                    notice = String::from_utf8_lossy(&output.stderr).into_owned();
                                }
                            }
                        }
                        KeyCode::Char('n') if side == "left" => {
                            let profile = match choose_profile(&mut terminal) {
                                Ok(Some(profile)) => profile,
                                Ok(None) => continue,
                                Err(error) => {
                                    notice = error.to_string();
                                    continue;
                                }
                            };
                            let kind = profile.id;
                            let fixed_directory = profile.directory.is_some();
                            let pick_conversation = profile.resume;
                            let initial = profile.directory.unwrap_or(env::var("HOME")?);
                            // Import picks a conversation from any project; its recorded cwd
                            // becomes the agent directory.
                            let imported = if kind == "claude-import" {
                                let session = match choose_saved_session(&mut terminal, None) {
                                    Ok(Some(session)) => session,
                                    Ok(None) => continue,
                                    Err(error) => {
                                        notice = error.to_string();
                                        continue;
                                    }
                                };
                                let idle = session.modified.elapsed().unwrap_or_default();
                                if idle < IMPORT_ACTIVE_WINDOW
                                    && !confirm(
                                        &mut terminal,
                                        &format!(
                                            "This conversation changed {}s ago and may still be open in another terminal. Exit it there first to avoid two processes writing one conversation. Import anyway?",
                                            idle.as_secs()
                                        ),
                                    )?
                                {
                                    continue;
                                }
                                Some(session)
                            } else {
                                None
                            };
                            let path = if let Some(session) = &imported {
                                session.directory.clone()
                            } else if fixed_directory {
                                initial
                            } else {
                                let Some(path) = choose_directory(&mut terminal, &initial)? else {
                                    continue;
                                };
                                path
                            };
                            let resumed = if imported.is_some() {
                                imported
                            } else if pick_conversation {
                                match choose_saved_session(&mut terminal, Some(&path)) {
                                    Ok(Some(session)) => Some(session),
                                    Ok(None) => continue,
                                    Err(error) => {
                                        notice = error.to_string();
                                        continue;
                                    }
                                }
                            } else {
                                None
                            };
                            let custom = if let Some(backend) = kind.strip_prefix("custom-") {
                                let line = ask(
                                    &mut terminal,
                                    "Command (runs without a shell)",
                                    &format!("{backend} "),
                                )?;
                                if line.trim().is_empty() {
                                    continue;
                                }
                                match parse_command_line(&line) {
                                    Ok(command) if !find_program(&command.argv[0]) => {
                                        notice = format!("Program not found: {}", command.argv[0]);
                                        continue;
                                    }
                                    Ok(command) => Some(command),
                                    Err(error) => {
                                        notice = error.to_string();
                                        continue;
                                    }
                                }
                            } else {
                                None
                            };
                            let label = custom
                                .as_ref()
                                .map(|command| command.argv.join(" "))
                                .unwrap_or(profile.label.clone());
                            let default_name = format!(
                                "{} · {}",
                                std::path::Path::new(&path)
                                    .file_name()
                                    .and_then(|p| p.to_str())
                                    .unwrap_or("Project"),
                                short_line(&label, 40)
                            );
                            let default_name = resumed
                                .as_ref()
                                .map(|session| session.title.clone())
                                .unwrap_or(default_name);
                            let name = ask(&mut terminal, "Agent name", &default_name)?;
                            if !kind.is_empty()
                                && !path.is_empty()
                                && !name.is_empty()
                                && let Err(e) = launch_agent(
                                    c,
                                    &kind,
                                    &path,
                                    &name,
                                    resumed.as_ref().map(|session| session.id.as_str()),
                                    custom.as_ref(),
                                )
                            {
                                notice = e.to_string();
                            }
                        }
                        KeyCode::Char('r') if side == "left" => {
                            if let Some(a) = chosen_agent {
                                let name = ask(&mut terminal, "Rename", &a.1)?;
                                if !name.trim().is_empty() {
                                    if !a.5 {
                                        tm(&["rename-window", "-t", &a.4, &name])?;
                                    }
                                    c.execute(
                                        "UPDATE agents SET name=? WHERE id=?",
                                        params![name, a.0],
                                    )?;
                                }
                            }
                        }
                        KeyCode::Char('c') if side == "right" => {
                            if let Some(a) = agents.iter().find(|a| a.4 == last_active && !a.5) {
                                match tm(&["show-buffer"]) {
                                    Ok(text) => {
                                        let text = ask(
                                            &mut terminal,
                                            "Captured selection (edit before saving)",
                                            &text,
                                        )?;
                                        if !text.trim().is_empty() {
                                            c.execute(
                                                "INSERT INTO tasks(agent,text) VALUES(?,?)",
                                                params![a.0, text],
                                            )?;
                                        }
                                    }
                                    Err(_) => {
                                        notice =
                                            "Select and copy text using tmux copy mode first".into()
                                    }
                                }
                            }
                        }
                        KeyCode::Char('a') if side == "right" => {
                            if let Some(a) = agents.iter().find(|a| a.4 == last_active && !a.5) {
                                let text = ask(&mut terminal, "New task", "")?;
                                if !text.trim().is_empty() {
                                    c.execute(
                                        "INSERT INTO tasks(agent,text) VALUES(?,?)",
                                        params![a.0, text],
                                    )?;
                                }
                            }
                        }
                        KeyCode::Char('e') if side == "right" => {
                            if let Some(t) = tasks.iter().find(|t| t.0 == selected) {
                                let text: String =
                                    c.query_row("SELECT text FROM tasks WHERE id=?", [t.1], |r| {
                                        r.get(0)
                                    })?;
                                let edited = ask(&mut terminal, "Edit task", &text)?;
                                if !edited.trim().is_empty() {
                                    c.execute(
                                        "UPDATE tasks SET text=? WHERE id=?",
                                        params![edited, t.1],
                                    )?;
                                }
                            }
                        }
                        KeyCode::Char('d') | KeyCode::Delete if side == "right" => {
                            if let Some(t) = tasks.iter().find(|t| t.0 == selected)
                                && confirm(&mut terminal, "Delete this task?")?
                            {
                                c.execute("DELETE FROM tasks WHERE id=?", [t.1])?;
                            }
                        }
                        KeyCode::Char('R' | 'r') if side == "right" => {
                            if let Some(t) = tasks.iter().find(|t| t.0 == selected) {
                                let status:String=c.query_row("SELECT a.status FROM agents a JOIN tasks t ON a.id=t.agent WHERE t.id=?",[t.1],|r|r.get(0))?;
                                let allow_unknown = if status == "unknown" {
                                    confirm(
                                        &mut terminal,
                                        "Status unknown. Is the agent at its input prompt and ready for a paste?",
                                    )?
                                } else {
                                    false
                                };
                                if status == "unknown" && !allow_unknown {
                                    notice = "Staging cancelled".into();
                                    continue;
                                }
                                notice = match stage_with_policy(c, t.1, allow_unknown) {
                                    Ok(()) => "Staged: review and press Enter".into(),
                                    Err(e) => e.to_string(),
                                };
                            } else {
                                notice = "Select a task first (j/k)".into();
                            }
                        }

                        KeyCode::Down | KeyCode::Char('j') => {
                            selected = (selected + 1).min(rows.len().saturating_sub(1))
                        }
                        KeyCode::Up | KeyCode::Char('k') => selected = selected.saturating_sub(1),
                        KeyCode::Char('G') => selected = rows.len().saturating_sub(1),
                        KeyCode::Char('g') => {
                            if pending_g {
                                selected = 0;
                                pending_g = false;
                            } else {
                                pending_g = true;
                            }
                        }
                        KeyCode::Char('h' | 'l') if side == "right" => {
                            let parent =
                                headers.iter().rev().find(|h| h.0 <= selected && h.1 != -1);
                            if let Some(&(row, id)) = parent {
                                if code == KeyCode::Char('h') {
                                    collapsed.insert(id);
                                    selected = row;
                                } else {
                                    collapsed.remove(&id);
                                }
                                c.execute(
                                    "INSERT OR REPLACE INTO groups VALUES(?,?)",
                                    params![id, collapsed.contains(&id)],
                                )?;
                            }
                        }
                        KeyCode::Char('h' | 'l') if side == "left" => {
                            if code == KeyCode::Char('l') {
                                tm(&["select-pane", "-R"])?;
                            }
                        }
                        KeyCode::Enter if side == "left" => {
                            if chosen_agent.is_some_and(|a| a.5) {
                                notice = "Archived · s restores agent".into();
                                continue;
                            }
                            if let Some(a) = chosen_agent
                                && !a.5
                            {
                                tm(&["select-window", "-t", &a.4])?;
                                tm(&["select-pane", "-t", &a.3])?;
                            }
                        }
                        KeyCode::Char(' ') if side == "right" => {
                            if let Some(h) = headers.iter().find(|h| h.0 == selected && h.1 != -1) {
                                if !collapsed.insert(h.1) {
                                    collapsed.remove(&h.1);
                                }
                                c.execute(
                                    "INSERT OR REPLACE INTO groups VALUES(?,?)",
                                    params![h.1, collapsed.contains(&h.1)],
                                )?;
                            }
                            if let Some(t) = tasks.iter().find(|t| t.0 == selected) {
                                let win:String=c.query_row("SELECT a.win FROM agents a JOIN tasks t ON a.id=t.agent WHERE t.id=? AND a.archived=0",[t.1],|r|r.get(0)).unwrap_or_default();
                                if !win.is_empty() {
                                    tm(&["select-window", "-t", &win])?;
                                }
                                c.execute("UPDATE tasks SET done=1-done WHERE id=?", [t.1])?;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    })();
    disable_raw_mode()?;
    execute!(
        io::stdout(),
        LeaveAlternateScreen,
        event::DisableMouseCapture,
        event::DisableFocusChange
    )?;
    result
}
fn confirm(t: &mut Terminal<CrosstermBackend<io::Stdout>>, question: &str) -> Result<bool> {
    loop {
        t.draw(|f| {
            f.render_widget(
                Paragraph::new(format!("{question}\n\ny: Yes    n: No\nEsc: Cancel"))
                    .wrap(ratatui::widgets::Wrap { trim: false })
                    .block(pane_frame("Confirm · y/n", true)),
                f.area(),
            )
        })?;
        if let Event::Key(key) = event::read()? {
            match key.code {
                KeyCode::Char('y' | 'Y') => return Ok(true),
                KeyCode::Char('n' | 'N') | KeyCode::Esc | KeyCode::Enter => return Ok(false),
                _ => {}
            }
        }
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum EditMode {
    Insert,
    Normal,
}
#[derive(PartialEq, Debug)]
enum EditOutcome {
    Continue,
    Save,
    Cancel,
}
// A small Vim-style text editor for prompts. Starts in insert mode so plain typing
// behaves like an ordinary field; Esc enters normal mode, Esc again cancels.
struct TextEditor {
    text: Vec<char>,
    cursor: usize,
    mode: EditMode,
    pending: String,
    register: Vec<char>,
    register_lines: bool,
    undo: Vec<(Vec<char>, usize)>,
    redo: Vec<(Vec<char>, usize)>,
    last_find: Option<(char, char)>,
}
fn char_class(c: char, big: bool) -> u8 {
    if c.is_whitespace() {
        0
    } else if big || c.is_alphanumeric() || c == '_' {
        1
    } else {
        2
    }
}
enum Parsed {
    Incomplete,
    Invalid,
    Done,
}
impl TextEditor {
    fn new(initial: &str) -> Self {
        let text: Vec<char> = initial.chars().collect();
        let cursor = text.len();
        TextEditor {
            undo: vec![(text.clone(), cursor)],
            text,
            cursor,
            mode: EditMode::Insert,
            pending: String::new(),
            register: Vec::new(),
            register_lines: false,
            redo: Vec::new(),
            last_find: None,
        }
    }
    fn value(&self) -> String {
        self.text.iter().collect()
    }
    fn snapshot(&mut self) {
        self.undo.push((self.text.clone(), self.cursor));
        self.redo.clear();
    }
    fn line_start(&self, pos: usize) -> usize {
        let mut p = pos.min(self.text.len());
        while p > 0 && self.text[p - 1] != '\n' {
            p -= 1;
        }
        p
    }
    fn line_end(&self, pos: usize) -> usize {
        let mut p = pos.min(self.text.len());
        while p < self.text.len() && self.text[p] != '\n' {
            p += 1;
        }
        p
    }
    fn first_nonblank(&self, pos: usize) -> usize {
        let (mut p, end) = (self.line_start(pos), self.line_end(pos));
        while p < end && self.text[p].is_whitespace() {
            p += 1;
        }
        p
    }
    // Normal mode keeps the cursor on a character, never past the end of a line.
    fn clamp_normal(&mut self) {
        let (start, end) = (self.line_start(self.cursor), self.line_end(self.cursor));
        if self.cursor >= end && end > start {
            self.cursor = end - 1;
        }
    }
    fn enter_insert(&mut self, at: usize) {
        self.snapshot();
        self.cursor = at.min(self.text.len());
        self.mode = EditMode::Insert;
    }
    fn word_forward(&self, pos: usize, big: bool) -> usize {
        let n = self.text.len();
        let mut p = pos;
        if p >= n {
            return n;
        }
        let class = char_class(self.text[p], big);
        if class != 0 {
            while p < n && char_class(self.text[p], big) == class {
                p += 1;
            }
        }
        while p < n && char_class(self.text[p], big) == 0 {
            p += 1;
        }
        p
    }
    fn word_end(&self, pos: usize, big: bool) -> usize {
        let n = self.text.len();
        let mut p = pos + 1;
        while p < n && char_class(self.text[p], big) == 0 {
            p += 1;
        }
        if p >= n {
            return n.saturating_sub(1).max(pos.min(n.saturating_sub(1)));
        }
        let class = char_class(self.text[p], big);
        while p + 1 < n && char_class(self.text[p + 1], big) == class {
            p += 1;
        }
        p
    }
    fn word_back(&self, pos: usize, big: bool) -> usize {
        if pos == 0 {
            return 0;
        }
        let mut p = pos - 1;
        while p > 0 && char_class(self.text[p], big) == 0 {
            p -= 1;
        }
        let class = char_class(self.text[p], big);
        while p > 0 && char_class(self.text[p - 1], big) == class {
            p -= 1;
        }
        p
    }
    fn vertical(&self, pos: usize, down: bool) -> usize {
        let start = self.line_start(pos);
        let column = pos - start;
        let target = if down {
            let end = self.line_end(pos);
            if end >= self.text.len() {
                return pos;
            }
            end + 1
        } else {
            if start == 0 {
                return pos;
            }
            self.line_start(start - 1)
        };
        (target + column).min(self.line_end(target))
    }
    fn find(&self, pos: usize, kind: char, target: char, count: usize) -> Option<usize> {
        let (start, end) = (self.line_start(pos), self.line_end(pos));
        let mut p = pos;
        for i in 0..count {
            let skip = i == 0 && matches!(kind, 't' | 'T');
            p = match kind {
                'f' | 't' => ((p + 1 + skip as usize)..end).find(|&q| self.text[q] == target)?,
                _ => (start..p.saturating_sub(skip as usize))
                    .rev()
                    .find(|&q| self.text[q] == target)?,
            };
        }
        Some(match kind {
            't' => p - 1,
            'T' => p + 1,
            _ => p,
        })
    }
    // Returns (target, inclusive, linewise) for a motion; None if it needs more keys
    // (Some(None)) or is not a motion (None).
    fn motion(&mut self, keys: &[char], count: usize) -> Option<Option<(usize, bool, bool)>> {
        let c = *keys.first()?;
        let p = self.cursor;
        let mut target = p;
        Some(Some(match c {
            'h' => (
                p.saturating_sub(count).max(self.line_start(p)),
                false,
                false,
            ),
            'l' => ((p + count).min(self.line_end(p)), false, false),
            '0' => (self.line_start(p), false, false),
            '^' => (self.first_nonblank(p), false, false),
            '$' => (
                self.line_end(p).saturating_sub(1).max(self.line_start(p)),
                true,
                false,
            ),
            'w' | 'W' => {
                for _ in 0..count {
                    target = self.word_forward(target, c == 'W');
                }
                (target, false, false)
            }
            'e' | 'E' => {
                for _ in 0..count {
                    target = self.word_end(target, c == 'E');
                }
                (target, true, false)
            }
            'b' | 'B' => {
                for _ in 0..count {
                    target = self.word_back(target, c == 'B');
                }
                (target, false, false)
            }
            'j' | 'k' => {
                for _ in 0..count {
                    target = self.vertical(target, c == 'j');
                }
                (target, false, true)
            }
            'G' => (self.text.len(), false, true),
            'g' => match keys.get(1) {
                None => return Some(None),
                Some('g') => (0, false, true),
                Some(_) => return None,
            },
            'f' | 'F' | 't' | 'T' => {
                let Some(&target) = keys.get(1) else {
                    return Some(None);
                };
                self.last_find = Some((c, target));
                (
                    self.find(p, c, target, count)?,
                    matches!(c, 'f' | 't'),
                    false,
                )
            }
            ';' | ',' => {
                let (kind, target) = self.last_find?;
                let kind = if c == ',' {
                    match kind {
                        'f' => 'F',
                        'F' => 'f',
                        't' => 'T',
                        _ => 't',
                    }
                } else {
                    kind
                };
                (
                    self.find(p, kind, target, count)?,
                    matches!(kind, 'f' | 't'),
                    false,
                )
            }
            _ => return None,
        }))
    }
    fn text_object(&self, around: bool, big: bool) -> Option<(usize, usize)> {
        if self.text.is_empty() {
            return None;
        }
        let p = self.cursor.min(self.text.len() - 1);
        let class = char_class(self.text[p], big);
        let (mut start, mut end) = (p, p + 1);
        while start > 0 && char_class(self.text[start - 1], big) == class {
            start -= 1;
        }
        while end < self.text.len() && char_class(self.text[end], big) == class {
            end += 1;
        }
        if around {
            let trailing = end;
            while end < self.text.len() && self.text[end] == ' ' {
                end += 1;
            }
            if end == trailing {
                while start > 0 && self.text[start - 1] == ' ' {
                    start -= 1;
                }
            }
        }
        Some((start, end))
    }
    fn apply(&mut self, op: char, start: usize, end: usize, lines: bool) {
        let end = end.min(self.text.len());
        if start >= end && op != 'c' {
            return;
        }
        self.register = self.text[start..end].to_vec();
        self.register_lines = lines;
        if op == 'y' {
            self.cursor = start;
            self.clamp_normal();
            return;
        }
        self.snapshot();
        self.text.drain(start..end);
        self.cursor = start;
        if op == 'c' {
            self.mode = EditMode::Insert;
        } else {
            self.clamp_normal();
        }
    }
    fn apply_lines(&mut self, op: char, from: usize, to: usize) {
        let (a, b) = (from.min(to), from.max(to));
        let start = self.line_start(a);
        let end = self.line_end(b);
        self.register = self.text[start..end].to_vec();
        self.register_lines = true;
        match op {
            'y' => {}
            'c' => {
                self.snapshot();
                self.text.drain(start..end);
                self.cursor = start;
                self.mode = EditMode::Insert;
            }
            _ => {
                self.snapshot();
                let (s, e) = if end < self.text.len() {
                    (start, end + 1)
                } else {
                    (start.saturating_sub(1), end)
                };
                self.text.drain(s..e);
                self.cursor = self.first_nonblank(s.min(self.text.len()));
                self.clamp_normal();
            }
        }
    }
    fn paste(&mut self, after: bool, count: usize) {
        if self.register.is_empty() {
            return;
        }
        self.snapshot();
        let chunk: Vec<char> = (0..count).flat_map(|_| self.register.clone()).collect();
        if self.register_lines {
            let mut insert = chunk;
            let at = if after {
                insert.insert(0, '\n');
                self.line_end(self.cursor)
            } else {
                insert.push('\n');
                self.line_start(self.cursor)
            };
            self.text.splice(at..at, insert);
            self.cursor = if after { at + 1 } else { at };
        } else {
            let at = if after && self.cursor < self.line_end(self.cursor) {
                self.cursor + 1
            } else {
                self.cursor
            };
            let len = chunk.len();
            self.text.splice(at..at, chunk);
            self.cursor = at + len - 1;
        }
        self.clamp_normal();
    }
    fn count(keys: &[char], i: &mut usize) -> Option<usize> {
        let begin = *i;
        while *i < keys.len() && keys[*i].is_ascii_digit() && !(*i == begin && keys[*i] == '0') {
            *i += 1;
        }
        (*i > begin).then(|| {
            keys[begin..*i]
                .iter()
                .collect::<String>()
                .parse()
                .unwrap_or(1)
        })
    }
    fn run_normal(&mut self) -> Parsed {
        let keys: Vec<char> = self.pending.chars().collect();
        let mut i = 0;
        let count1 = Self::count(&keys, &mut i);
        let Some(&c) = keys.get(i) else {
            return Parsed::Incomplete;
        };
        let count = count1.unwrap_or(1);
        let p = self.cursor;
        match c {
            'd' | 'c' | 'y' => {
                i += 1;
                let count = count * Self::count(&keys, &mut i).unwrap_or(1);
                let Some(&m) = keys.get(i) else {
                    return Parsed::Incomplete;
                };
                if m == c {
                    let mut to = p;
                    for _ in 1..count {
                        to = self.vertical(to, true);
                    }
                    self.apply_lines(c, p, to);
                    return Parsed::Done;
                }
                if m == 'i' || m == 'a' {
                    return match keys.get(i + 1) {
                        None => Parsed::Incomplete,
                        Some(&o @ ('w' | 'W')) => {
                            if let Some((s, e)) = self.text_object(m == 'a', o == 'W') {
                                self.apply(c, s, e, false);
                            }
                            Parsed::Done
                        }
                        Some(_) => Parsed::Invalid,
                    };
                }
                // Like Vim, cw on a word changes to its end rather than the next word.
                let m =
                    if c == 'c' && m == 'w' && p < self.text.len() && !self.text[p].is_whitespace()
                    {
                        'e'
                    } else if c == 'c'
                        && m == 'W'
                        && p < self.text.len()
                        && !self.text[p].is_whitespace()
                    {
                        'E'
                    } else {
                        m
                    };
                let mut rest = vec![m];
                rest.extend_from_slice(&keys[i + 1..]);
                match self.motion(&rest, count) {
                    None => Parsed::Invalid,
                    Some(None) => Parsed::Incomplete,
                    Some(Some((target, inclusive, lines))) => {
                        if lines {
                            self.apply_lines(c, p, target.min(self.text.len()));
                        } else {
                            let (mut s, mut e) = (p.min(target), p.max(target));
                            if inclusive {
                                e += 1;
                            }
                            // dw on a line's last word stops at the line end.
                            if matches!(m, 'w' | 'W')
                                && e > self.line_end(p)
                                && p < self.line_end(p)
                            {
                                e = self.line_end(p);
                            }
                            s = s.min(e);
                            self.apply(c, s, e, false);
                        }
                        Parsed::Done
                    }
                }
            }
            'r' => match keys.get(i + 1) {
                None => Parsed::Incomplete,
                Some(&with) => {
                    if p + count <= self.line_end(p) {
                        self.snapshot();
                        self.text[p..p + count].fill(with);
                        self.cursor = p + count - 1;
                    }
                    Parsed::Done
                }
            },
            'i' => {
                self.enter_insert(p);
                Parsed::Done
            }
            'a' => {
                let at = if p < self.line_end(p) { p + 1 } else { p };
                self.enter_insert(at);
                Parsed::Done
            }
            'I' => {
                let at = self.first_nonblank(p);
                self.enter_insert(at);
                Parsed::Done
            }
            'A' => {
                let at = self.line_end(p);
                self.enter_insert(at);
                Parsed::Done
            }
            'o' | 'O' => {
                let at = if c == 'o' {
                    self.line_end(p)
                } else {
                    self.line_start(p)
                };
                self.enter_insert(at);
                self.text.insert(at, '\n');
                self.cursor = if c == 'o' { at + 1 } else { at };
                Parsed::Done
            }
            'x' => {
                let end = (p + count).min(self.line_end(p));
                self.apply('d', p, end, false);
                Parsed::Done
            }
            'X' => {
                let start = p.saturating_sub(count).max(self.line_start(p));
                self.apply('d', start, p, false);
                Parsed::Done
            }
            'D' | 'C' => {
                let end = self.line_end(p);
                self.apply(if c == 'D' { 'd' } else { 'c' }, p, end, false);
                Parsed::Done
            }
            's' => {
                let end = (p + count).min(self.line_end(p));
                self.apply('c', p, end, false);
                Parsed::Done
            }
            'S' => {
                self.apply_lines('c', p, p);
                Parsed::Done
            }
            'p' | 'P' => {
                self.paste(c == 'p', count);
                Parsed::Done
            }
            'u' => {
                for _ in 0..count {
                    if self.undo.len() > 1 || (self.undo.len() == 1 && self.undo[0].0 != self.text)
                    {
                        let state = self.undo.pop().unwrap_or_default();
                        self.redo.push((self.text.clone(), self.cursor));
                        (self.text, self.cursor) = state;
                        if self.undo.is_empty() {
                            self.undo.push((self.text.clone(), self.cursor));
                        }
                    }
                }
                self.clamp_normal();
                Parsed::Done
            }
            '~' => {
                let end = (p + count).min(self.line_end(p));
                if p < end {
                    self.snapshot();
                    for ch in &mut self.text[p..end] {
                        let c = *ch;
                        *ch = if c.is_uppercase() {
                            c.to_lowercase().next().unwrap_or(c)
                        } else {
                            c.to_uppercase().next().unwrap_or(c)
                        };
                    }
                    self.cursor = end;
                    self.clamp_normal();
                }
                Parsed::Done
            }
            'J' => {
                let end = self.line_end(p);
                if end < self.text.len() {
                    self.snapshot();
                    self.text[end] = ' ';
                    self.cursor = end;
                }
                Parsed::Done
            }
            _ => match self.motion(&keys[i..], count) {
                None => Parsed::Invalid,
                Some(None) => Parsed::Incomplete,
                Some(Some((target, _, _))) => {
                    self.cursor = if c == 'G' {
                        self.first_nonblank(self.text.len())
                    } else if c == 'g' {
                        self.first_nonblank(0)
                    } else {
                        target
                    };
                    self.clamp_normal();
                    Parsed::Done
                }
            },
        }
    }
    fn redo(&mut self) {
        if let Some(state) = self.redo.pop() {
            self.undo.push((self.text.clone(), self.cursor));
            (self.text, self.cursor) = state;
            self.clamp_normal();
        }
    }
    fn leave_insert(&mut self) {
        self.mode = EditMode::Normal;
        if self.undo.last().is_some_and(|(text, _)| *text == self.text) && self.undo.len() > 1 {
            self.undo.pop();
        }
        if self.cursor > self.line_start(self.cursor) {
            self.cursor -= 1;
        }
        self.clamp_normal();
    }
    fn insert_str(&mut self, s: &str) {
        for ch in s.chars() {
            self.text.insert(self.cursor, ch);
            self.cursor += 1;
        }
    }
    fn handle_key(&mut self, key: event::KeyEvent) -> EditOutcome {
        let control = key.modifiers.contains(event::KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(event::KeyModifiers::ALT);
        if key.code == KeyCode::Enter {
            return EditOutcome::Save;
        }
        if self.mode == EditMode::Insert {
            match key.code {
                KeyCode::Esc => self.leave_insert(),
                // Esc typed quickly before a key can arrive as Alt-key through tmux.
                KeyCode::Char(c) if alt && !control => {
                    self.leave_insert();
                    return self.handle_key(event::KeyEvent::new(
                        KeyCode::Char(c),
                        event::KeyModifiers::NONE,
                    ));
                }
                KeyCode::Char('u') if control => {
                    let start = self.line_start(self.cursor);
                    self.text.drain(start..self.cursor);
                    self.cursor = start;
                }
                KeyCode::Char('w') if control => {
                    let start = self
                        .word_back(self.cursor, false)
                        .max(self.line_start(self.cursor));
                    self.text.drain(start..self.cursor);
                    self.cursor = start;
                }
                KeyCode::Char(c) if !control => self.insert_str(&c.to_string()),
                KeyCode::Backspace => {
                    if self.cursor > 0 {
                        self.cursor -= 1;
                        self.text.remove(self.cursor);
                    }
                }
                KeyCode::Delete => {
                    if self.cursor < self.text.len() {
                        self.text.remove(self.cursor);
                    }
                }
                KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
                KeyCode::Right => self.cursor = (self.cursor + 1).min(self.text.len()),
                KeyCode::Home => self.cursor = self.line_start(self.cursor),
                KeyCode::End => self.cursor = self.line_end(self.cursor),
                KeyCode::Up => self.cursor = self.vertical(self.cursor, false),
                KeyCode::Down => self.cursor = self.vertical(self.cursor, true),
                _ => {}
            }
            return EditOutcome::Continue;
        }
        let mapped = match key.code {
            KeyCode::Esc if self.pending.is_empty() => return EditOutcome::Cancel,
            KeyCode::Esc => {
                self.pending.clear();
                return EditOutcome::Continue;
            }
            KeyCode::Char('r') if control => {
                self.redo();
                return EditOutcome::Continue;
            }
            KeyCode::Char(_) if control => return EditOutcome::Continue,
            KeyCode::Char(c) => c,
            KeyCode::Left | KeyCode::Backspace => 'h',
            KeyCode::Right => 'l',
            KeyCode::Up => 'k',
            KeyCode::Down => 'j',
            KeyCode::Home => '0',
            KeyCode::End => '$',
            KeyCode::Delete => 'x',
            _ => return EditOutcome::Continue,
        };
        self.pending.push(mapped);
        match self.run_normal() {
            Parsed::Incomplete => {}
            Parsed::Invalid | Parsed::Done => self.pending.clear(),
        }
        EditOutcome::Continue
    }
    fn paste_text(&mut self, text: &str) {
        if self.mode == EditMode::Normal {
            self.enter_insert(self.cursor);
        }
        self.insert_str(text);
    }
}
// Hard-wrap text to `width` columns and locate the cursor as (row, column).
fn editor_rows(text: &[char], cursor: usize, width: usize) -> (Vec<Vec<char>>, (usize, usize)) {
    let width = width.max(1);
    let mut rows = vec![Vec::new()];
    let mut at = (0, 0);
    for index in 0..=text.len() {
        let row = rows.len() - 1;
        let column = rows[row].len();
        if index == cursor {
            at = if column >= width {
                (row + 1, 0)
            } else {
                (row, column)
            };
        }
        let Some(&c) = text.get(index) else {
            break;
        };
        if c == '\n' {
            rows.push(Vec::new());
            continue;
        }
        if column >= width {
            rows.push(Vec::new());
        }
        let last = rows.len() - 1;
        rows[last].push(if c.is_control() { ' ' } else { c });
    }
    while rows.len() <= at.0 {
        rows.push(Vec::new());
    }
    (rows, at)
}
fn ask(
    t: &mut Terminal<CrosstermBackend<io::Stdout>>,
    title: &str,
    initial: &str,
) -> Result<String> {
    let mut editor = TextEditor::new(initial);
    loop {
        t.draw(|f| {
            let area = f.area();
            f.render_widget(
                Block::default().borders(Borders::ALL).title(title),
                area,
            );
            let width = area.width.saturating_sub(2) as usize;
            let footer_height = 4u16;
            let text_top = area.y + 3;
            let text_height = area
                .height
                .saturating_sub(3 + footer_height + 1) as usize;
            f.render_widget(
                Paragraph::new(title.to_string()),
                Rect::new(area.x + 1, area.y + 1, area.width.saturating_sub(2), 1),
            );
            let (rows, (row, column)) = editor_rows(&editor.text, editor.cursor, width);
            let offset = row.saturating_sub(text_height.saturating_sub(1));
            let cursor_style = if editor.mode == EditMode::Insert {
                Style::default().bg(Color::LightYellow).fg(Color::Black)
            } else {
                Style::default().add_modifier(Modifier::REVERSED)
            };
            let lines = rows
                .iter()
                .enumerate()
                .skip(offset)
                .take(text_height)
                .map(|(r, chars)| {
                    if r != row {
                        return Line::from(chars.iter().collect::<String>());
                    }
                    let before: String = chars.iter().take(column).collect();
                    let under = chars.get(column).copied().unwrap_or(' ');
                    let after: String = chars.iter().skip(column + 1).collect();
                    Line::from(vec![
                        Span::raw(before),
                        Span::styled(under.to_string(), cursor_style),
                        Span::raw(after),
                    ])
                })
                .collect::<Vec<_>>();
            f.render_widget(
                Paragraph::new(lines),
                Rect::new(
                    area.x + 1,
                    text_top,
                    area.width.saturating_sub(2),
                    text_height as u16,
                ),
            );
            let (mode, help) = if editor.mode == EditMode::Insert {
                (
                    Span::styled("-- INSERT --", Style::default().fg(Color::LightYellow).bold()),
                    "Enter save · Esc normal mode",
                )
            } else {
                (
                    Span::styled("-- NORMAL --", Style::default().fg(Color::LightCyan).bold()),
                    "Enter save · Esc cancel · i/a insert · hjkl w b e 0 $ f t · x dd cw ciw · u ^R · p",
                )
            };
            f.render_widget(
                Paragraph::new(vec![
                    Line::from(vec![mode, Span::raw(format!(" {}", editor.pending))]),
                    Line::styled(help, Style::default().fg(Color::DarkGray)),
                ])
                .wrap(ratatui::widgets::Wrap { trim: true }),
                Rect::new(
                    area.x + 1,
                    area.y + area.height.saturating_sub(footer_height + 1),
                    area.width.saturating_sub(2),
                    footer_height,
                ),
            );
        })?;
        match event::read()? {
            Event::Key(key) if key.kind != event::KeyEventKind::Release => {
                match editor.handle_key(key) {
                    EditOutcome::Continue => {}
                    EditOutcome::Save => return Ok(editor.value()),
                    EditOutcome::Cancel => return Ok(String::new()),
                }
            }
            Event::Paste(text) => editor.paste_text(&text),
            _ => {}
        }
    }
}
fn stage(c: &Connection, id: i64) -> Result<()> {
    stage_with_policy(c, id, false)
}
fn stage_with_policy(c: &Connection, id: i64, allow_unknown: bool) -> Result<()> {
    paste_task(c, id, allow_unknown, true).map(|_| ())
}
// Paste a task into its source terminal with bracketed paste. Never sends Enter.
// Returns the pane so the queue can submit explicitly queued tasks.
fn paste_task(c: &Connection, id: i64, allow_unknown: bool, focus: bool) -> Result<String> {
    let (text,pane,win,status,archived):(String,String,String,String,bool)=c.query_row("SELECT t.text,a.pane,a.win,a.status,a.archived FROM tasks t JOIN agents a ON a.id=t.agent WHERE t.id=?",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
    if archived || !(status == "idle" || (allow_unknown && status == "unknown")) {
        return Err(format!("Cannot stage: agent is {status}").into());
    }
    let agent: i64 = c.query_row("SELECT agent FROM tasks WHERE id=?", [id], |r| r.get(0))?;
    let owner = tm(&[
        "show-options",
        "-w",
        "-v",
        "-t",
        &win,
        "@micromanager_agent",
    ])?;
    let role = tm(&[
        "show-options",
        "-p",
        "-v",
        "-t",
        &pane,
        "@micromanager_role",
    ])?;
    if owner != agent.to_string() || role != "agent" {
        return Err("Source agent identity changed; refresh the workspace".into());
    }
    if tm(&["display-message", "-p", "-t", &pane, "#{pane_dead}"])? != "0" {
        return Err("Agent exited".into());
    }
    let mut child = tm_command()
        .args(["load-buffer", "-b", "micromanager-stage", "-"])
        .stdin(std::process::Stdio::piped())
        .spawn()?;
    use std::io::Write;
    child
        .stdin
        .take()
        .ok_or("No stdin")?
        .write_all(clean_text(&text).as_bytes())?;
    if !child.wait()?.success() {
        return Err("Could not load task".into());
    }
    tm(&[
        "paste-buffer",
        "-p",
        "-d",
        "-b",
        "micromanager-stage",
        "-t",
        &pane,
    ])?;
    if focus {
        tm(&["select-window", "-t", &win])?;
        tm(&["select-pane", "-t", &pane])?;
    }
    Ok(pane)
}
// How long an agent must stay Free after its turn ends before a queued task is sent.
const QUEUE_SETTLE: Duration = Duration::from_secs(1);
fn queue_task(c: &Connection, id: i64, queue: bool) -> Result<()> {
    let (agent, done, status, archived): (i64, bool, String, bool) = c.query_row(
        "SELECT t.agent,t.done,a.status,a.archived FROM tasks t JOIN agents a ON a.id=t.agent WHERE t.id=?",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    if !queue {
        c.execute("UPDATE tasks SET queued=NULL WHERE id=?", [id])?;
        return Ok(());
    }
    if archived {
        return Err("Cannot queue: agent is archived".into());
    }
    if done {
        return Err("Cannot queue a completed task".into());
    }
    if !matches!(status.as_str(), "idle" | "busy" | "waiting") {
        return Err(
            "Cannot queue: status unknown, so the end of the turn cannot be detected".into(),
        );
    }
    c.execute(
        "UPDATE tasks SET queued=(SELECT COALESCE(MAX(queued),0)+1 FROM tasks WHERE agent=?) WHERE id=? AND queued IS NULL",
        params![agent, id],
    )?;
    Ok(())
}
// The first queued task of every Free, active agent, as (agent, task).
fn next_queued(c: &Connection) -> Result<Vec<(i64, i64)>> {
    let mut query = c.prepare(
        "SELECT t.agent,t.id FROM tasks t JOIN agents a ON a.id=t.agent \
         WHERE t.queued IS NOT NULL AND t.done=0 AND a.archived=0 AND a.status='idle' AND a.pane!='' AND a.win!='' \
         AND NOT EXISTS(SELECT 1 FROM activity v WHERE v.agent=a.id AND v.interrupted) \
         AND t.queued=(SELECT MIN(q.queued) FROM tasks q WHERE q.agent=t.agent AND q.queued IS NOT NULL AND q.done=0) \
         ORDER BY t.agent",
    )?;
    let rows = query
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}
// Submit an explicitly queued task: paste, then Enter. The task leaves the queue
// first so a failure can never paste it twice; it is re-queued if delivery fails.
fn deliver_queued(c: &Connection, agent: i64, task: i64) -> Result<()> {
    let order: Option<i64> =
        c.query_row("SELECT queued FROM tasks WHERE id=?", [task], |r| r.get(0))?;
    c.execute("UPDATE tasks SET queued=NULL WHERE id=?", [task])?;
    let sent = paste_task(c, task, false, false).and_then(|pane| {
        // Let the bracketed paste land before submitting it.
        std::thread::sleep(Duration::from_millis(150));
        tm(&["send-keys", "-t", &pane, "Enter"]).map(|_| ())
    });
    if let Err(error) = sent {
        c.execute(
            "UPDATE tasks SET queued=? WHERE id=? AND queued IS NULL",
            params![order, task],
        )?;
        return Err(error);
    }
    // A prompt was submitted: the agent is working until its hooks say otherwise.
    record_activity(
        c,
        agent,
        "busy",
        "UserPromptSubmit",
        &serde_json::Value::Null,
        unix_now(),
    )?;
    // Remember the task so the end of this turn checks it off.
    c.execute(
        "UPDATE activity SET sent_task=? WHERE agent=?",
        params![task, agent],
    )?;
    Ok(())
}
// Read-then-write transactions must take the write lock up front: a deferred one
// that later upgrades gets SQLITE_BUSY immediately (ignoring busy_timeout) whenever
// another process wrote in between, which silently dropped hook status updates.
fn write_transaction(c: &Connection) -> rusqlite::Result<rusqlite::Transaction<'_>> {
    rusqlite::Transaction::new_unchecked(c, rusqlite::TransactionBehavior::Immediate)
}
// Move a card up (-1) or down (+1) within its group (active or archived). The group is
// renumbered in its current display order so positions stay dense. Returns false at an edge.
fn move_agent(c: &Connection, id: i64, delta: i64) -> Result<bool> {
    let tx = write_transaction(c)?;
    let archived: bool =
        tx.query_row("SELECT archived FROM agents WHERE id=?", [id], |r| r.get(0))?;
    let mut ids = tx
        .prepare("SELECT id FROM agents WHERE archived=? ORDER BY COALESCE(position,id),id")?
        .query_map([archived], |r| r.get::<_, i64>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let from = ids.iter().position(|&a| a == id).ok_or("Agent not found")?;
    let to = from as i64 + delta;
    if to < 0 || to >= ids.len() as i64 {
        return Ok(false);
    }
    ids.swap(from, to as usize);
    for (position, agent) in ids.iter().enumerate() {
        tx.execute(
            "UPDATE agents SET position=? WHERE id=?",
            params![position as i64, agent],
        )?;
    }
    tx.commit()?;
    Ok(true)
}
fn delete_archived(c: &Connection, id: i64) -> Result<()> {
    let tx = write_transaction(c)?;
    let archived: bool =
        tx.query_row("SELECT archived FROM agents WHERE id=?", [id], |r| r.get(0))?;
    if !archived {
        return Err("Running sessions must be stopped and archived first".into());
    }
    tx.execute("DELETE FROM tasks WHERE agent=?", [id])?;
    tx.execute("DELETE FROM groups WHERE agent=?", [id])?;
    tx.execute("DELETE FROM activity WHERE agent=?", [id])?;
    tx.execute("DELETE FROM resume_sessions WHERE agent=?", [id])?;
    tx.execute("DELETE FROM agents WHERE id=? AND archived=1", [id])?;
    tx.commit()?;
    Ok(())
}
fn reconcile_snapshot(c: &Connection, snapshot: &str) -> Result<()> {
    let mut query = c.prepare("SELECT id,pane,win,archived FROM agents")?;
    let rows = query
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, bool>(3)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    for (id, pane, win, archived) in rows {
        // A blank reference is an agent being created, not a dead process.
        if pane.is_empty() || win.is_empty() {
            continue;
        }
        let found = snapshot
            .lines()
            .map(|line| line.split('|').collect::<Vec<_>>())
            .find(|fields| fields.len() >= 5 && fields[0] == pane);
        let alive = found.as_ref().is_some_and(|fields| {
            fields[1] == win
                && fields[2] == "0"
                && fields[3] == id.to_string()
                && fields[4] == "agent"
        });
        // Ownership markers may be temporarily unavailable during setup. Do not guess.
        if found
            .as_ref()
            .is_some_and(|fields| fields[1] == win && fields[3].is_empty())
        {
            continue;
        }
        if alive && archived {
            c.execute(
                "UPDATE agents SET archived=0,status='unknown' WHERE id=?",
                [id],
            )?;
            c.execute("INSERT OR REPLACE INTO groups VALUES(?,0)", [id])?;
        } else if !alive && !archived {
            c.execute(
                "UPDATE agents SET archived=1,status='exited' WHERE id=?",
                [id],
            )?;
            c.execute("INSERT OR REPLACE INTO groups VALUES(?,1)", [id])?;
        }
    }
    Ok(())
}
fn reconcile(c: &Connection) -> Result<()> {
    // Only a successful snapshot is evidence that a pane is gone.
    let snapshot = tm(&[
        "list-panes",
        "-s",
        "-t",
        "agents",
        "-F",
        "#{pane_id}|#{window_id}|#{pane_dead}|#{@micromanager_agent}|#{@micromanager_role}",
    ])?;
    reconcile_snapshot(c, &snapshot)
}
// Auto-collapse layout (toggled with Ctrl-Space b): unfocused sidebars shrink to a
// slim status strip; the focused one expands to a readable width.
const SLIM_WIDTH: i64 = 3;
fn layout_auto(c: &Connection) -> bool {
    c.query_row(
        "SELECT value FROM preferences WHERE key='layout'",
        [],
        |r| r.get::<_, i64>(0),
    )
    .is_ok_and(|value| value == 1)
}
fn saved_width(c: &Connection, side: &str) -> i64 {
    c.query_row("SELECT value FROM preferences WHERE key=?", [side], |r| {
        r.get(0)
    })
    .unwrap_or(if side == "left" { 22 } else { 36 })
}
// Expanded: at least a readable minimum, capped at 45% of the window unless the user's
// saved width is already larger. Collapsed: the slim strip.
fn sidebar_width(saved: i64, side: &str, window_width: i64, expanded: bool) -> i64 {
    if !expanded {
        return SLIM_WIDTH;
    }
    let minimum = if side == "left" { 32 } else { 46 };
    let cap = (window_width * 45 / 100).max(saved);
    saved.max(minimum).min(cap).max(SLIM_WIDTH + 1)
}
// Size one window's sidebars for the current mode.
fn apply_sidebar_layout(c: &Connection, window: &str, auto: bool) -> Result<()> {
    let panes = tm(&[
        "list-panes",
        "-t",
        window,
        "-F",
        "#{pane_id}|#{@micromanager_role}|#{pane_active}|#{window_width}",
    ])?;
    for line in panes.lines() {
        let fields: Vec<_> = line.split('|').collect();
        if fields.len() != 4 || !matches!(fields[1], "left" | "right") {
            continue;
        }
        let saved = saved_width(c, fields[1]);
        let width = if auto {
            let window_width = fields[3].parse().unwrap_or(0);
            sidebar_width(saved, fields[1], window_width, fields[2] == "1")
        } else {
            saved
        };
        let _ = tm(&["resize-pane", "-t", fields[0], "-x", &width.to_string()]);
    }
    Ok(())
}
// The system clipboard command for tmux copy-pipe: macOS, then Wayland, then X11.
fn clipboard_command(available: impl Fn(&str) -> bool, wayland: bool) -> Option<&'static str> {
    if available("pbcopy") {
        Some("pbcopy")
    } else if wayland && available("wl-copy") {
        Some("wl-copy")
    } else if available("xclip") {
        Some("xclip -selection clipboard")
    } else if available("xsel") {
        Some("xsel --clipboard --input")
    } else {
        None
    }
}
fn save_width(c: &Connection, side: &str, width: i64) -> Result<()> {
    c.execute(
        "INSERT INTO preferences VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value WHERE value IS NOT excluded.value",
        params![side, width],
    )?;
    Ok(())
}
fn coordinate(c: &Connection) -> Result<()> {
    let file: String = c.query_row(
        "SELECT file FROM pragma_database_list WHERE name='main'",
        [],
        |r| r.get(0),
    )?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(std::path::Path::new(&file).with_extension("lock"))?;
    if lock.try_lock().is_err() {
        return Ok(());
    }
    {
        use std::io::Write;
        lock.set_len(0)?;
        writeln!(&lock, "{}", std::process::id())?;
    }
    let generation = std::fs::metadata(env::current_exe()?)?.modified()?;
    let mut previous = String::new();
    let mut free_since: std::collections::HashMap<i64, std::time::Instant> =
        std::collections::HashMap::new();
    let mut transcripts = TranscriptSeen::new();
    loop {
        if std::fs::metadata(env::current_exe()?)?.modified()? != generation {
            return Ok(());
        }
        // One tmux call per tick: every pane with what reconciliation and sidebar
        // upkeep need. Each spawned process is also inspected by endpoint security
        // tools, so per-window calls are avoided. A failed snapshot means no session.
        let Ok(snapshot) = tm(&[
            "list-panes",
            "-s",
            "-t",
            "=agents",
            "-F",
            "#{pane_id}|#{window_id}|#{pane_dead}|#{@micromanager_agent}|#{@micromanager_role}|#{pane_width}|#{pane_active}|#{window_width}|#{window_active}",
        ]) else {
            return Ok(());
        };
        if reconcile_snapshot(c, &snapshot).is_err() {
            std::thread::sleep(Duration::from_millis(500));
            continue;
        }
        let _ = settle_interrupted(c, &mut transcripts);
        let ready = next_queued(c).unwrap_or_default();
        free_since.retain(|agent, _| ready.iter().any(|(id, _)| id == agent));
        for (agent, task) in ready {
            let since = *free_since
                .entry(agent)
                .or_insert_with(std::time::Instant::now);
            if since.elapsed() >= QUEUE_SETTLE {
                free_since.remove(&agent);
                let _ = deliver_queued(c, agent, task);
            }
        }
        let active = snapshot
            .lines()
            .map(|line| line.split('|').collect::<Vec<_>>())
            .find(|f| f.len() == 9 && f[8] == "1")
            .map(|f| f[1].to_string())
            .unwrap_or_default();
        let mut q =
            c.prepare("SELECT id,pane,win FROM agents WHERE archived=0 AND pane!='' AND win!=''")?;
        let agents = q
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for (_id, pane, win) in agents {
            // This window's panes as pane|dead|role|width|active|window_width.
            let panes = snapshot
                .lines()
                .map(|line| line.split('|').collect::<Vec<_>>())
                .filter(|f| f.len() == 9 && f[1] == win)
                .map(|f| [f[0], f[2], f[4], f[5], f[6], f[7]].join("|"))
                .collect::<Vec<_>>()
                .join("\n");
            if panes.is_empty() {
                continue;
            }
            for (side, default_width) in [("left", 22), ("right", 36)] {
                let found = panes
                    .lines()
                    .find(|line| line.split('|').nth(2) == Some(side));
                if let Some(line) = found {
                    let fields: Vec<_> = line.split('|').collect();
                    if fields[1] == "1" {
                        tm(&[
                            "respawn-pane",
                            "-k",
                            "-t",
                            fields[0],
                            env::current_exe()?.to_str().ok_or("Invalid path")?,
                            "panel",
                            side,
                        ])?;
                    }
                    if win == active {
                        if previous == active {
                            // Write only on change: an idle write every tick would wake
                            // every sidebar (data_version) and churn the WAL file.
                            // Slim/expanded sizes in auto mode are never the user's width.
                            if let Ok(width) = fields[3].parse::<i64>()
                                && !layout_auto(c)
                                && width > SLIM_WIDTH + 1
                            {
                                save_width(c, side, width)?;
                            }
                        } else {
                            let saved = saved_width(c, side);
                            let width = if layout_auto(c) {
                                let window_width = fields[5].parse().unwrap_or(0);
                                sidebar_width(saved, side, window_width, fields[4] == "1")
                            } else {
                                saved
                            };
                            let _ = tm(&["resize-pane", "-t", fields[0], "-x", &width.to_string()]);
                        }
                    }
                } else {
                    let exe = env::current_exe()?;
                    let width = if layout_auto(c) {
                        SLIM_WIDTH
                    } else {
                        default_width
                    }
                    .to_string();
                    let mut args = vec![
                        "split-window",
                        "-d",
                        "-P",
                        "-F",
                        "#{pane_id}",
                        "-h",
                        "-t",
                        &pane,
                        "-l",
                        &width,
                    ];
                    if side == "left" {
                        args.push("-b")
                    }
                    args.extend([exe.to_str().ok_or("Invalid path")?, "panel", side]);
                    if let Ok(new) = tm(&args) {
                        tm(&["set-option", "-p", "-t", &new, "@micromanager_role", side])?;
                    }
                }
            }
        }
        previous = active;
        std::thread::sleep(Duration::from_millis(1000));
    }
}
fn clean_text(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect()
}
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
fn elapsed(start: Option<i64>, now: i64) -> String {
    match start {
        Some(start) => {
            let seconds = now.saturating_sub(start).max(0);
            if seconds >= 3600 {
                format!(
                    "{}:{:02}:{:02}",
                    seconds / 3600,
                    seconds / 60 % 60,
                    seconds % 60
                )
            } else {
                format!("{}:{:02}", seconds / 60, seconds % 60)
            }
        }
        None => "—".into(),
    }
}
fn status_color(state: &str, archived: bool) -> Color {
    if archived {
        return Color::LightBlue;
    }
    match state {
        "busy" => Color::Yellow,
        "idle" => Color::Green,
        "waiting" => Color::LightYellow,
        _ => Color::Gray,
    }
}
fn short_line(text: &str, width: usize) -> String {
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean: String = clean.chars().filter(|c| !c.is_control()).collect();
    if clean.chars().count() > width {
        format!(
            "{}…",
            clean
                .chars()
                .take(width.saturating_sub(1))
                .collect::<String>()
        )
    } else {
        clean
    }
}
fn tool_summary(payload: &serde_json::Value) -> String {
    let name = payload["tool_name"].as_str().unwrap_or("");
    if name.is_empty() {
        return String::new();
    }
    let input = &payload["tool_input"];
    let detail = input["command"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| {
            input["command"].as_array().map(|v| {
                v.iter()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
        })
        .or_else(|| {
            ["file_path", "path", "pattern", "query"]
                .iter()
                .find_map(|key| input[*key].as_str().map(str::to_owned))
        });
    short_line(
        &match detail {
            Some(d) => format!("{name}: {d}"),
            None => name.to_string(),
        },
        240,
    )
}
fn record_activity(
    c: &Connection,
    id: i64,
    state: &str,
    event: &str,
    payload: &serde_json::Value,
    now: i64,
) -> Result<()> {
    if !["idle", "busy", "waiting", "unknown"].contains(&state) {
        return Err("Invalid state".into());
    }
    let tx = write_transaction(c)?;
    let active: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM agents WHERE id=? AND archived=0)",
        [id],
        |r| r.get(0),
    )?;
    if !active {
        return Ok(());
    }
    tx.execute("INSERT OR IGNORE INTO activity(agent) VALUES(?)", [id])?;
    if let Some(native) = payload["session_id"]
        .as_str()
        .filter(|id| valid_session_id(id))
    {
        tx.execute("INSERT INTO resume_sessions(agent,native_id) VALUES(?,?) ON CONFLICT(agent) DO UPDATE SET native_id=excluded.native_id",params![id,native])?;
    }
    if let Some(path) = payload["transcript_path"]
        .as_str()
        .filter(|p| !p.is_empty())
    {
        tx.execute(
            "UPDATE activity SET transcript=? WHERE agent=?",
            params![path, id],
        )?;
    }
    let (mut started, mut tool, mut tool_id, mut running): (Option<i64>, String, String, bool) = tx
        .query_row(
            "SELECT started,last_tool,tool_id,running FROM activity WHERE agent=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
    // QueuedPrompt (a message typed mid-turn) keeps the running turn's timer and tool.
    if event == "UserPromptSubmit" {
        started = Some(now);
        tool.clear();
        tool_id.clear();
        running = false;
    }
    if matches!(state, "busy" | "waiting") && started.is_none() {
        started = Some(now);
    }
    if matches!(event, "PreToolUse" | "PermissionRequest") {
        let summary = tool_summary(payload);
        if !summary.is_empty() {
            tool = summary;
            tool_id = payload["tool_use_id"].as_str().unwrap_or("").into();
            running = event == "PreToolUse";
        }
    } else if event == "PostToolUse" && payload["tool_use_id"].as_str().unwrap_or("") == tool_id {
        running = false;
    }
    if matches!(state, "idle" | "unknown") {
        started = None;
        running = false;
    }
    tx.execute(
        "UPDATE activity SET started=?,last_tool=?,tool_id=?,running=?,interrupted=? WHERE agent=?",
        params![started, tool, tool_id, running, event == "Interrupted", id],
    )?;
    // A queued task is done when the turn it started ends normally. An interrupted
    // turn or an ended session leaves it unchecked.
    if event == "Stop" {
        tx.execute(
            "UPDATE tasks SET done=1 WHERE agent=?1 AND done=0 AND id=(SELECT sent_task FROM activity WHERE agent=?1)",
            [id],
        )?;
    }
    if matches!(
        event,
        "Stop" | "Interrupted" | "SessionStart" | "SessionEnd"
    ) {
        tx.execute("UPDATE activity SET sent_task=NULL WHERE agent=?", [id])?;
    }
    tx.execute("UPDATE agents SET status=? WHERE id=?", params![state, id])?;
    tx.commit()?;
    Ok(())
}
// Claude Code fires no Stop hook when the user presses Esc; it records an explicit
// "[Request interrupted by user]" user entry in the transcript instead. True when the
// latest conversational entry is that marker, written at or after the turn started.
fn turn_was_interrupted(transcript: &std::path::Path, started: i64) -> bool {
    use std::io::{Read, Seek};
    let Ok(mut file) = std::fs::File::open(transcript) else {
        return false;
    };
    let length = file.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = file.seek(std::io::SeekFrom::Start(length.saturating_sub(262144)));
    let mut tail = Vec::new();
    if file.read_to_end(&mut tail).is_err() {
        return false;
    }
    let text = String::from_utf8_lossy(&tail);
    for line in text.lines().rev() {
        if !line.contains("\"type\":\"user\"") && !line.contains("\"type\":\"assistant\"") {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        match entry["type"].as_str() {
            Some("assistant") => return false,
            Some("user") => {}
            _ => continue,
        }
        let content = &entry["message"]["content"];
        let first_text = content.as_str().map(str::to_owned).or_else(|| {
            content.as_array().and_then(|parts| {
                parts
                    .iter()
                    .find(|part| part["type"] == "text")
                    .and_then(|part| part["text"].as_str().map(str::to_owned))
            })
        });
        let marker = first_text
            .as_deref()
            .is_some_and(|t| t.starts_with("[Request interrupted by user"));
        return marker
            && entry["timestamp"]
                .as_str()
                .and_then(iso_to_unix)
                .is_some_and(|at| at >= started);
    }
    false
}
type TranscriptSeen = std::collections::HashMap<i64, (u64, std::time::SystemTime)>;
// Mark Working/Needs-you agents Free when their transcript shows an Esc interrupt.
// A transcript is re-read only when its size or modification time changed.
fn settle_interrupted(c: &Connection, seen: &mut TranscriptSeen) -> Result<()> {
    let running = c
        .prepare("SELECT a.id,v.transcript,v.started FROM agents a JOIN activity v ON v.agent=a.id WHERE a.archived=0 AND a.status IN ('busy','waiting') AND v.started IS NOT NULL AND v.transcript!=''")?
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    seen.retain(|agent, _| running.iter().any(|(id, _, _)| id == agent));
    for (id, transcript, started) in running {
        let path = std::path::Path::new(&transcript);
        let Ok(meta) = std::fs::metadata(path) else {
            continue;
        };
        let stamp = (meta.len(), meta.modified()?);
        if seen.get(&id) == Some(&stamp) {
            continue;
        }
        seen.insert(id, stamp);
        if turn_was_interrupted(path, started) {
            record_activity(
                c,
                id,
                "idle",
                "Interrupted",
                &serde_json::Value::Null,
                unix_now(),
            )?;
        }
    }
    Ok(())
}
// Parse an RFC 3339 UTC timestamp such as 2026-12-15T03:43:42.123Z to Unix seconds.
fn iso_to_unix(text: &str) -> Option<i64> {
    let (date, time) = text.split_once('T')?;
    let mut d = date.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let time = time.trim_end_matches('Z');
    let mut t = time.split(':');
    let (h, min) = (
        t.next()?.parse::<i64>().ok()?,
        t.next()?.parse::<i64>().ok()?,
    );
    let sec = t.next()?.split('.').next()?.parse::<i64>().ok()?;
    // Days from civil (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some((era * 146097 + doe - 719468) * 86400 + h * 3600 + min * 60 + sec)
}
// True when Claude Code's transcript shows this exact prompt was just enqueued, i.e.
// typed while a turn was running. Reads only a bounded tail of the transcript.
fn prompt_was_enqueued(transcript: &std::path::Path, prompt: &str, now: i64) -> bool {
    use std::io::{Read, Seek};
    let Ok(mut file) = std::fs::File::open(transcript) else {
        return false;
    };
    let length = file.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = file.seek(std::io::SeekFrom::Start(length.saturating_sub(262144)));
    let mut tail = Vec::new();
    if file.read_to_end(&mut tail).is_err() {
        return false;
    }
    String::from_utf8_lossy(&tail)
        .lines()
        .rev()
        .filter(|line| line.contains("\"queue-operation\""))
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .any(|entry| {
            entry["operation"] == "enqueue"
                && entry["content"].as_str() == Some(prompt)
                && entry["timestamp"]
                    .as_str()
                    .and_then(iso_to_unix)
                    .is_some_and(|at| at >= now - 30 && at <= now + 5)
        })
}
fn prompt_joins_running_turn(
    c: &Connection,
    id: i64,
    payload: &serde_json::Value,
    now: i64,
) -> bool {
    let running: bool = c
        .query_row(
            "SELECT a.status IN ('busy','waiting') AND v.started IS NOT NULL FROM agents a JOIN activity v ON v.agent=a.id WHERE a.id=?",
            [id],
            |r| r.get(0),
        )
        .unwrap_or(false);
    let (Some(path), Some(prompt)) = (
        payload["transcript_path"].as_str(),
        payload["prompt"].as_str(),
    ) else {
        return false;
    };
    if !running {
        return false;
    }
    let path = std::path::Path::new(path);
    // The enqueue entry may land a moment after the hook starts; check twice.
    prompt_was_enqueued(path, prompt, now) || {
        std::thread::sleep(Duration::from_millis(150));
        prompt_was_enqueued(path, prompt, now)
    }
}
// Only web links are opened; anything else (file:, custom app schemes) is ignored.
fn web_link(text: &str) -> Option<&str> {
    let text = text.trim();
    let lower = text.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))?;
    if rest.is_empty()
        || rest.starts_with('/')
        || text.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    Some(text)
}
// The http(s) URL covering character column `x` of a screen line, if any.
fn url_at(line: &str, x: usize) -> Option<String> {
    let chars: Vec<char> = line.chars().collect();
    let text: String = chars.iter().collect::<String>().to_ascii_lowercase();
    let lowered: Vec<char> = text.chars().collect();
    let mut start = 0;
    while start < chars.len() {
        let found = ["https://", "http://"].iter().filter_map(|scheme| {
            let pattern: Vec<char> = scheme.chars().collect();
            (start..chars.len().saturating_sub(pattern.len() - 1))
                .find(|&i| lowered[i..i + pattern.len()] == pattern[..])
        });
        let begin = found.min()?;
        let mut end = begin;
        while end < chars.len()
            && !chars[end].is_whitespace()
            && !matches!(chars[end], '<' | '>' | '"' | '\'' | '`' | '|' | '│' | '┃')
        {
            end += 1;
        }
        // Trailing punctuation belongs to the sentence, unless it closes a "(" in the URL.
        while end > begin {
            let last = chars[end - 1];
            let opens = chars[begin..end].iter().filter(|&&c| c == '(').count();
            let closes = chars[begin..end].iter().filter(|&&c| c == ')').count();
            if matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | ']' | '}')
                || (last == ')' && closes > opens)
            {
                end -= 1;
            } else {
                break;
            }
        }
        if (begin..end).contains(&x) {
            let url: String = chars[begin..end].iter().collect();
            return web_link(&url).map(str::to_owned);
        }
        start = end.max(begin + 1);
    }
    None
}
// Map a click at screen (x, y) into logical lines captured with `capture-pane -J`
// (wrapped rows joined) starting at screen row `first_row`, then find its URL.
fn url_in_joined(lines: &[&str], first_row: i64, width: usize, x: usize, y: i64) -> Option<String> {
    let width = width.max(1);
    let mut row = first_row;
    for line in lines {
        let length = line.chars().count();
        let rows = length.div_ceil(width).max(1) as i64;
        if (row..row + rows).contains(&y) {
            return url_at(line, (y - row) as usize * width + x);
        }
        row += rows;
    }
    None
}
// A URL wrapped by the terminal spans rows; read the joined lines around the click.
fn url_at_pane(pane: &str, x: usize, y: i64) -> Option<String> {
    let info = tm(&[
        "display-message",
        "-p",
        "-t",
        pane,
        "#{pane_width} #{history_size}",
    ])
    .ok()?;
    let mut info = info.split_whitespace().map(|v| v.parse::<i64>().ok());
    let (width, history) = (info.next()??, info.next()??);
    let first = (y - 40).max(-history);
    let text = tm(&[
        "capture-pane",
        "-p",
        "-J",
        "-t",
        pane,
        "-S",
        &first.to_string(),
        "-E",
        &(y + 40).to_string(),
    ])
    .ok()?;
    url_in_joined(
        &text.lines().collect::<Vec<_>>(),
        first,
        width as usize,
        x,
        y,
    )
}
fn open_in_background(url: &str) -> Result<()> {
    // Tests (and other platforms) can override the opener; it receives the URL as one argument.
    let mut command = match env::var("MICROMANAGER_OPEN_COMMAND") {
        Ok(custom) if !custom.trim().is_empty() => {
            let parsed = parse_command_line(&custom)?;
            let mut command = Command::new(&parsed.argv[0]);
            command.args(&parsed.argv[1..]).envs(parsed.env);
            command
        }
        _ if cfg!(target_os = "macos") => {
            let mut command = Command::new("open");
            command.arg("-g");
            command
        }
        _ => Command::new("xdg-open"),
    };
    let status = command
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    if !status.success() {
        return Err("Could not open link".into());
    }
    Ok(())
}
fn hook_settings() -> Result<serde_json::Value> {
    let exe = shell_quote(env::current_exe()?.to_str().ok_or("Invalid path")?);
    let mut hooks = serde_json::Map::new();
    for (event, state) in [
        ("SessionStart", "idle"),
        ("UserPromptSubmit", "busy"),
        ("PreToolUse", "busy"),
        ("PermissionRequest", "waiting"),
        ("PostToolUse", "busy"),
        ("Stop", "idle"),
        ("SessionEnd", "unknown"),
    ] {
        hooks.insert(event.into(),serde_json::json!([{"hooks":[{"type":"command","command":format!("{exe} hook {state} {event}")}]}]));
    }
    Ok(serde_json::json!({"hooks":hooks}))
}
// Codex trusts each hooks.json entry by its exact command (and position), so the
// command must not change when the executable is rebuilt or moved. Hooks call a
// stable shim in the data directory; only the shim's target is rewritten.
fn codex_hook_settings(shim: &std::path::Path) -> Result<serde_json::Value> {
    let shim = shell_quote(shim.to_str().ok_or("Invalid hook path")?);
    let mut hooks = serde_json::Map::new();
    for (event, state) in [
        ("SessionStart", "idle"),
        ("UserPromptSubmit", "busy"),
        ("PreToolUse", "busy"),
        ("PermissionRequest", "waiting"),
        ("PostToolUse", "busy"),
        ("Stop", "idle"),
        ("SessionEnd", "unknown"),
    ] {
        hooks.insert(
            event.into(),
            serde_json::json!([{"hooks":[{"type":"command","command":format!("{shim} {state} {event}")}]}]),
        );
    }
    Ok(serde_json::json!({"hooks": hooks}))
}
// True for hook commands written by any Micromanager/agentdesk version.
fn is_own_codex_hook(command: &str) -> bool {
    let program = command
        .strip_prefix('\'')
        .and_then(|rest| rest.split_once('\''))
        .map(|(program, _)| program)
        .unwrap_or_else(|| command.split_whitespace().next().unwrap_or(""));
    let name = std::path::Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    let rest = command.rsplit(' ').take(3).collect::<Vec<_>>();
    matches!(name, "micromanager" | "agentdesk" | "codex-hook")
        && rest.iter().any(|word| {
            matches!(
                *word,
                "SessionStart"
                    | "UserPromptSubmit"
                    | "PreToolUse"
                    | "PermissionRequest"
                    | "PostToolUse"
                    | "Stop"
                    | "SessionEnd"
            )
        })
}
// Merge Micromanager's hooks into a hooks.json value. Our previous entries are
// replaced in place (keeping their position) and duplicates dropped; other hooks
// are untouched. Returns true when the value changed.
fn merge_codex_hooks(value: &mut serde_json::Value, settings: &serde_json::Value) -> Result<bool> {
    if !value["hooks"].is_object() {
        return Err("Invalid Codex hooks.json: hooks must be an object".into());
    }
    let before = value.clone();
    let hooks = value["hooks"].as_object_mut().ok_or("Invalid hooks")?;
    for (event, entries) in settings["hooks"]
        .as_object()
        .ok_or("Invalid generated hooks")?
    {
        let list = hooks
            .entry(event.clone())
            .or_insert(serde_json::json!([]))
            .as_array_mut()
            .ok_or("Invalid hook event")?;
        let entry = entries[0].clone();
        let ours = |group: &serde_json::Value| {
            group["hooks"].as_array().is_some_and(|hooks| {
                hooks
                    .iter()
                    .any(|hook| hook["command"].as_str().is_some_and(is_own_codex_hook))
            })
        };
        match list.iter().position(ours) {
            Some(first) => {
                list[first] = entry;
                let mut index = 0;
                list.retain(|group| {
                    index += 1;
                    index - 1 == first || !ours(group)
                });
            }
            None => list.push(entry),
        }
    }
    Ok(*value != before)
}
fn install_codex_hooks() -> Result<bool> {
    let directory = data_dir()?;
    std::fs::create_dir_all(&directory)?;
    let mut shim = directory.join("codex-hook");
    // Codex trusts hook entries by exact command text: keep a trusted pre-rename path
    // (now a symlink to the moved directory) instead of forcing a re-trust.
    if let Some(parent) = directory.parent() {
        let legacy = parent.join("agentdesk/codex-hook");
        let home = env::var("CODEX_HOME").unwrap_or(format!("{}/.codex", env::var("HOME")?));
        let hooks = std::fs::read_to_string(format!("{home}/hooks.json")).unwrap_or_default();
        if legacy != shim
            && legacy.exists()
            && hooks.contains(&shell_quote(legacy.to_str().unwrap_or("")))
        {
            shim = legacy;
        }
    }
    let exe = env::current_exe()?;
    let script = format!(
        "#!/bin/sh\n# Written by Micromanager: forwards Codex hooks to the current executable.\nexec {} hook \"$@\"\n",
        shell_quote(exe.to_str().ok_or("Invalid executable path")?)
    );
    if std::fs::read_to_string(&shim).ok().as_deref() != Some(script.as_str()) {
        use std::os::unix::fs::PermissionsExt;
        let tmp = shim.with_extension("tmp");
        std::fs::write(&tmp, &script)?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
        std::fs::rename(tmp, &shim)?;
    }
    let home = env::var("CODEX_HOME").unwrap_or(format!("{}/.codex", env::var("HOME")?));
    std::fs::create_dir_all(&home)?;
    let path = std::path::Path::new(&home).join("hooks.json");
    let mut value: serde_json::Value = if path.exists() {
        serde_json::from_slice(&std::fs::read(&path)?)?
    } else {
        serde_json::json!({"hooks":{}})
    };
    let changed = merge_codex_hooks(&mut value, &codex_hook_settings(&shim)?)?;
    if changed {
        if path.exists() {
            let backup = path.with_extension(format!(
                "json.backup-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_nanos()
            ));
            std::fs::copy(&path, backup)?;
        }
        let tmp = path.with_extension("json.micromanager-tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&value)?)?;
        std::fs::rename(tmp, path)?;
    }
    Ok(changed)
}
fn main() -> Result<()> {
    let args: Vec<String> = env::args().collect();
    let command = args.get(1).map(String::as_str);
    if matches!(command, Some("--version" | "-V" | "version")) {
        println!("micromanager {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if command.is_none()
        && socket_name() == SOCKET
        && tm(&["has-session", "-t", "=agents"]).is_err()
    {
        migrate_directories()?;
    }
    if !matches!(command, Some("hook" | "poke" | "open-link" | "codex-hooks")) {
        migrate_tmux_names()?;
    }
    let c = db()?;
    match args.get(1).map(String::as_str) {
        Some("hook") => {
            // Agents started before the rename only carry AGENTDESK_AGENT_ID.
            if let Ok(id) =
                env::var("MICROMANAGER_AGENT_ID").or_else(|_| env::var("AGENTDESK_AGENT_ID"))
                && let Ok(id) = id.parse::<i64>()
            {
                let state = args.get(2).map(String::as_str).unwrap_or("unknown");
                use std::io::Read;
                let payload: serde_json::Value =
                    serde_json::from_reader(io::stdin().take(2 * 1024 * 1024))
                        .unwrap_or(serde_json::Value::Null);
                let event = args
                    .get(3)
                    .map(String::as_str)
                    .or_else(|| payload["hook_event_name"].as_str())
                    .unwrap_or("");
                let now = unix_now();
                // A message typed while the agent works is queued by Claude Code and
                // fires UserPromptSubmit mid-turn; it must not restart the turn timer.
                let event = if event == "UserPromptSubmit"
                    && prompt_joins_running_turn(&c, id, &payload, now)
                {
                    "QueuedPrompt"
                } else {
                    event
                };
                record_activity(&c, id, state, event, &payload, now)?;
            }
            Ok(())
        }
        Some("coordinate") => coordinate(&c),
        Some("status") => {
            let id = args.get(2).ok_or("Missing agent ID")?.parse::<i64>()?;
            let state = args.get(3).ok_or("Missing status")?;
            if !["idle", "busy", "waiting", "unknown"].contains(&state.as_str()) {
                return Err("Invalid status".into());
            }
            record_activity(&c, id, state, "", &serde_json::Value::Null, unix_now())?;
            Ok(())
        }
        Some("layout") => {
            let auto = match args.get(2).map(String::as_str).unwrap_or("toggle") {
                "auto" => true,
                "fixed" => false,
                "toggle" => !layout_auto(&c),
                _ => return Err("Usage: micromanager layout [toggle|auto|fixed]".into()),
            };
            let set = |value: i64| {
                c.execute(
                    "INSERT OR REPLACE INTO preferences VALUES('layout',?)",
                    [value],
                )
            };
            // Order matters: the coordinator saves sidebar widths only in fixed mode, so
            // switch to auto before shrinking, and restore widths before leaving auto.
            if auto {
                set(1)?;
            }
            for window in tm(&["list-windows", "-t", "agents", "-F", "#{window_id}"])?.lines() {
                apply_sidebar_layout(&c, window, auto)?;
            }
            if !auto {
                set(0)?;
            }
            let _ = tm(&[
                "display-message",
                if auto {
                    "Sidebars: auto-collapse (focus one to expand) · Ctrl-Space b"
                } else {
                    "Sidebars: fixed width · Ctrl-Space b"
                },
            ]);
            Ok(())
        }
        Some("poke") => {
            c.execute(
                "INSERT OR REPLACE INTO preferences VALUES('wake',?)",
                [std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_nanos()
                    .to_string()],
            )?;
            Ok(())
        }
        Some("open-link") => {
            let value = |name: &str| {
                args.iter()
                    .skip(2)
                    .find_map(|arg| arg.strip_prefix(&format!("--{name}=")))
                    .unwrap_or("")
            };
            let x = value("x").parse::<usize>().unwrap_or(usize::MAX);
            let y = value("y").parse::<i64>().ok();
            let pane = value("pane");
            let url = web_link(value("link"))
                .map(str::to_owned)
                .or_else(|| {
                    y.filter(|_| pane.starts_with('%'))
                        .and_then(|y| url_at_pane(pane, x, y))
                })
                .or_else(|| url_at(value("line"), x));
            let message = match url {
                Some(url) => match open_in_background(&url) {
                    Ok(()) => format!(
                        "Opened in background: {}",
                        url.split('/').nth(2).unwrap_or(&url)
                    ),
                    Err(error) => error.to_string(),
                },
                None => "No web link under the pointer".into(),
            };
            let _ = tm(&["display-message", &message]);
            Ok(())
        }
        Some("codex-hooks") => {
            if install_codex_hooks()? {
                println!(
                    "Updated Codex hooks (backup saved next to hooks.json). In Codex, open /hooks and trust the Micromanager entries once."
                );
            } else {
                println!("Codex hooks already up to date.");
            }
            Ok(())
        }
        Some("run") => {
            if args.len() != 6 || !matches!(args[2].as_str(), "claude" | "codex") {
                return Err(
                    "Usage: micromanager run claude|codex DIRECTORY NAME 'COMMAND LINE'".into(),
                );
            }
            let command = parse_command_line(&args[5])?;
            launch_agent(
                &c,
                &format!("custom-{}", args[2]),
                &args[3],
                &args[4],
                None,
                Some(&command),
            )
        }
        Some("queue") => {
            let id = args
                .get(2)
                .ok_or("Usage: micromanager queue TASK_ID [--remove]")?
                .parse()?;
            queue_task(&c, id, args.get(3).map(String::as_str) != Some("--remove"))
        }
        Some("stage") => {
            let id = args.get(2).ok_or("Missing task ID")?.parse()?;
            if args.get(3).map(String::as_str) == Some("--allow-unknown") {
                stage_with_policy(&c, id, true)
            } else {
                stage(&c, id)
            }
        }
        Some("restore") => {
            let id = args.get(2).ok_or("Missing agent ID")?.parse::<i64>()?;
            let (name, kind, path): (String, String, String) = c.query_row(
                "SELECT name,kind,path FROM agents WHERE id=? AND archived=1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            let native_id: Option<String> = args.get(3).cloned().or_else(|| {
                c.query_row(
                    "SELECT native_id FROM resume_sessions WHERE agent=?",
                    [id],
                    |r| r.get(0),
                )
                .ok()
            });
            let backend = kind_backend(&kind);
            let command: Option<String> = c
                .query_row("SELECT command FROM agents WHERE id=?", [id], |r| r.get(0))
                .ok()
                .flatten();
            let custom = command
                .as_deref()
                .map(CustomCommand::from_json)
                .transpose()?;
            // A custom Claude command without a recorded ID simply starts again.
            if backend == "claude" && native_id.is_none() && custom.is_none() {
                return Err("No recorded conversation ID: use s in the left sidebar to select the saved conversation".into());
            }
            launch_agent(
                &c,
                &kind,
                &path,
                &name,
                native_id.as_deref(),
                custom.as_ref(),
            )?;
            let new = c.last_insert_rowid();
            let (pane, win): (String, String) =
                c.query_row("SELECT pane,win FROM agents WHERE id=?", [new], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
            // A restored agent starts fresh: never auto-submit an old queue into it.
            c.execute(
                "UPDATE tasks SET agent=?,queued=NULL WHERE agent=?",
                params![new, id],
            )?;
            delete_archived(&c, id)?;
            let _ = (pane, win);
            Ok(())
        }
        Some("capture") => {
            let pane =
                env::var("TMUX_PANE").unwrap_or(tm(&["display-message", "-p", "#{pane_id}"])?);
            let id: i64 = c.query_row(
                "SELECT id FROM agents WHERE pane=? AND archived=0",
                [pane],
                |r| r.get(0),
            )?;
            let text = tm(&["show-buffer"])?;
            if text.trim().is_empty() {
                return Err("Copy selected text in tmux first".into());
            }
            enable_raw_mode()?;
            execute!(io::stdout(), EnterAlternateScreen)?;
            let mut t = Terminal::new(CrosstermBackend::new(io::stdout()))?;
            let result = ask(&mut t, "Save selected text as task", &text);
            disable_raw_mode()?;
            execute!(io::stdout(), LeaveAlternateScreen)?;
            let text = result?;
            if !text.trim().is_empty() {
                c.execute(
                    "INSERT INTO tasks(agent,text) VALUES(?,?)",
                    params![id, text],
                )?;
            }
            Ok(())
        }
        Some("reconcile") => reconcile(&c),
        Some("refresh") => {
            install_navigation()?;
            reconcile(&c)?;
            Command::new(env::current_exe()?)
                .arg("coordinate")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()?;
            let exe = env::current_exe()?;
            let panes = tm(&[
                "list-panes",
                "-s",
                "-t",
                "agents",
                "-F",
                "#{pane_id}|#{@micromanager_role}|#{@micromanager_agent}|#{window_name}",
            ])?;
            for line in panes.lines() {
                let mut fields: Vec<_> = line.split('|').collect();
                // Workspaces created before welcome tagging have an unmarked welcome sidebar.
                if fields.len() == 4
                    && fields[1].is_empty()
                    && fields[2].is_empty()
                    && fields[3] == "Welcome"
                {
                    tm(&[
                        "set-option",
                        "-p",
                        "-t",
                        fields[0],
                        "@micromanager_role",
                        "left",
                    ])?;
                    fields[1] = "left";
                }
                if fields.len() == 4 && matches!(fields[1], "left" | "right") {
                    tm(&[
                        "respawn-pane",
                        "-k",
                        "-t",
                        fields[0],
                        exe.to_str().ok_or("Invalid path")?,
                        "panel",
                        fields[1],
                    ])?;
                }
            }
            Ok(())
        }
        Some("navigation") => install_navigation(),
        Some("panel") => panel(&c, args.get(2).map(String::as_str).unwrap_or("left")),
        Some("new") => {
            if !(5..=6).contains(&args.len()) {
                return Err("Usage: micromanager new PROFILE DIRECTORY NAME [SESSION_UUID]".into());
            }
            if let Some(id) = args.get(5) {
                add_with_resume(&c, &args[2], &args[3], &args[4], Some(id))
            } else {
                add(&c, &args[2], &args[3], &args[4])
            }
        }
        Some("task") => {
            if args.len() != 4 {
                return Err("Usage: micromanager task AGENT_ID TEXT".into());
            }
            let id = args[2].parse::<i64>()?;
            let exists: bool = c.query_row(
                "SELECT EXISTS(SELECT 1 FROM agents WHERE id=?)",
                [id],
                |r| r.get(0),
            )?;
            if !exists || args[3].trim().is_empty() {
                return Err("Task requires an existing agent and nonempty text".into());
            }
            c.execute(
                "INSERT INTO tasks(agent,text) VALUES(?,?)",
                params![id, args[3]],
            )?;
            Ok(())
        }
        Some("rename") => {
            let id = args.get(2).ok_or("Missing ID")?.parse::<i64>()?;
            let name = args.get(3).ok_or("Missing name")?;
            let win: String =
                c.query_row("SELECT win FROM agents WHERE id=?", [id], |r| r.get(0))?;
            tm(&["rename-window", "-t", &win, name])?;
            c.execute("UPDATE agents SET name=? WHERE id=?", params![name, id])?;
            Ok(())
        }
        _ => {
            if tm(&["has-session", "-t", "=agents"]).is_err() {
                let exe = env::current_exe()?;
                tm(&[
                    "-f",
                    "/dev/null",
                    "new-session",
                    "-d",
                    "-s",
                    "agents",
                    "-n",
                    "Welcome",
                    exe.to_str().ok_or("Invalid path")?,
                    "panel",
                    "left",
                ])?;
                tm(&["set-option", "-t", "agents", "@micromanager", "1"])?;
                // Tag the welcome sidebar so refresh reloads it with new UI code.
                tm(&[
                    "set-option",
                    "-p",
                    "-t",
                    "agents:Welcome",
                    "@micromanager_role",
                    "left",
                ])?;
            } else if tm(&["show-options", "-v", "-t", "agents", "@micromanager"])? != "1" {
                return Err("Existing agents session is not owned by Micromanager".into());
            }
            tm(&["set-option", "-t", "agents", "status", "off"])?;
            tm(&["set-option", "-t", "agents", "mouse", "on"])?;
            install_navigation()?;
            Command::new(env::current_exe()?)
                .arg("coordinate")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()?;
            let status = tm_command()
                .env_remove("TMUX")
                .args(["attach-session", "-t", "agents"])
                .status()?;
            if !status.success() {
                return Err("Could not attach".into());
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn activity_db() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE agents(id INTEGER PRIMARY KEY,status TEXT,archived INTEGER DEFAULT 0); INSERT INTO agents(id,status) VALUES(1,'unknown'); CREATE TABLE activity(agent INTEGER PRIMARY KEY,started INTEGER,last_tool TEXT DEFAULT '',tool_id TEXT DEFAULT '',running INTEGER DEFAULT 0,transcript TEXT DEFAULT '',interrupted INTEGER DEFAULT 0,sent_task INTEGER);CREATE TABLE resume_sessions(agent INTEGER PRIMARY KEY,native_id TEXT NOT NULL);CREATE TABLE tasks(id INTEGER PRIMARY KEY,agent INTEGER,text TEXT,done INTEGER DEFAULT 0,queued INTEGER);").unwrap();
        c
    }
    #[test]
    fn archive_stays_above_help_and_overflow_scrolls_independently() {
        let mut scroll = (0, 0);
        let small = left_card_layout(1, 0, 0, 40, &mut scroll);
        assert_eq!(small.iter().find(|(row, _)| *row == 1).unwrap().1, 31);
        let many = left_card_layout(20, 0, 19, 40, &mut scroll);
        assert_eq!(many.iter().find(|(row, _)| *row == 20).unwrap().1, 31);
        assert!(many.iter().any(|(row, _)| *row == 19));
        let expanded = left_card_layout(20, 10, 30, 40, &mut scroll);
        assert!(expanded.iter().any(|(row, _)| *row == 30));
        assert_eq!(expanded.last().unwrap().1 + 4, 35);
    }
    #[test]
    fn queue_sends_first_task_only_to_free_agents_and_refuses_unknown() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE agents(id INTEGER PRIMARY KEY,name TEXT,kind TEXT,path TEXT,pane TEXT,win TEXT,archived INTEGER DEFAULT 0,status TEXT DEFAULT 'unknown'); CREATE TABLE tasks(id INTEGER PRIMARY KEY,agent INTEGER,text TEXT,done INTEGER DEFAULT 0,queued INTEGER); CREATE TABLE activity(agent INTEGER PRIMARY KEY,interrupted INTEGER DEFAULT 0); INSERT INTO agents(id,pane,win,status) VALUES(1,'%1','@1','busy'),(2,'%2','@2','unknown'),(3,'%3','@3','idle'); INSERT INTO tasks(id,agent,text) VALUES(10,1,'a'),(11,1,'b'),(12,2,'c'),(13,1,'done'),(14,3,'d');").unwrap();
        c.execute("UPDATE tasks SET done=1 WHERE id=13", [])
            .unwrap();
        queue_task(&c, 11, true).unwrap();
        queue_task(&c, 10, true).unwrap();
        queue_task(&c, 11, true).unwrap(); // already queued: keeps its place
        assert!(
            queue_task(&c, 12, true).is_err(),
            "unknown status cannot detect turn end"
        );
        assert!(
            queue_task(&c, 13, true).is_err(),
            "completed tasks are not queued"
        );
        // Busy agents get nothing; order follows queue time, not task id.
        assert!(next_queued(&c).unwrap().is_empty());
        c.execute("UPDATE agents SET status='idle' WHERE id=1", [])
            .unwrap();
        assert_eq!(next_queued(&c).unwrap(), vec![(1, 11)]);
        c.execute("UPDATE agents SET status='waiting' WHERE id=1", [])
            .unwrap();
        assert!(next_queued(&c).unwrap().is_empty());
        c.execute("UPDATE agents SET status='idle' WHERE id=1", [])
            .unwrap();
        // An Esc interrupt (no Stop hook) pauses the queue until a hook reports Free.
        c.execute("INSERT INTO activity VALUES(1,1)", []).unwrap();
        assert!(next_queued(&c).unwrap().is_empty());
        c.execute("UPDATE activity SET interrupted=0 WHERE agent=1", [])
            .unwrap();
        queue_task(&c, 11, false).unwrap();
        assert_eq!(next_queued(&c).unwrap(), vec![(1, 10)]);
        // Archived agents and agents still being created never receive queued work.
        c.execute("UPDATE agents SET archived=1 WHERE id=1", [])
            .unwrap();
        queue_task(&c, 14, true).unwrap();
        c.execute("UPDATE agents SET pane='' WHERE id=3", [])
            .unwrap();
        assert!(next_queued(&c).unwrap().is_empty());
        assert!(
            queue_task(&c, 10, true).is_err(),
            "archived agents refuse queueing"
        );
    }
    // Feed keys to the editor; `\x1b` is Esc, other chars are typed as-is.
    fn feed(editor: &mut TextEditor, keys: &str) -> EditOutcome {
        let mut outcome = EditOutcome::Continue;
        for c in keys.chars() {
            let code = match c {
                '\x1b' => KeyCode::Esc,
                '\n' => KeyCode::Enter,
                c => KeyCode::Char(c),
            };
            outcome = editor.handle_key(event::KeyEvent::new(code, event::KeyModifiers::NONE));
        }
        outcome
    }
    fn edited(initial: &str, keys: &str) -> (String, usize) {
        let mut editor = TextEditor::new(initial);
        feed(&mut editor, keys);
        (editor.value(), editor.cursor)
    }
    #[test]
    fn editor_supports_vim_motions_and_operators() {
        // Insert mode by default; Esc steps back onto the last character.
        assert_eq!(edited("", "fix bug\x1b"), ("fix bug".into(), 6));
        assert_eq!(edited("fix the bug", "\x1b0w"), ("fix the bug".into(), 4));
        assert_eq!(edited("fix the bug", "\x1b0e"), ("fix the bug".into(), 2));
        assert_eq!(edited("fix the bug", "\x1b$b"), ("fix the bug".into(), 8));
        assert_eq!(edited("fix the bug", "\x1b02w"), ("fix the bug".into(), 8));
        assert_eq!(edited("fix the bug", "\x1b0fb"), ("fix the bug".into(), 8));
        assert_eq!(edited("fix the bug", "\x1b0tb"), ("fix the bug".into(), 7));
        assert_eq!(edited("a-b-c", "\x1b0f-;"), ("a-b-c".into(), 3));
        assert_eq!(edited("fix.the bug", "\x1b0w"), ("fix.the bug".into(), 3));
        assert_eq!(edited("fix.the bug", "\x1b0W"), ("fix.the bug".into(), 8));
        // Operators with motions, counts and text objects.
        assert_eq!(edited("fix the bug", "\x1b0dw").0, "the bug");
        assert_eq!(edited("fix the bug", "\x1b0d2w").0, "bug");
        assert_eq!(edited("fix the bug", "\x1b0wcwa\x1b").0, "fix a bug");
        assert_eq!(edited("fix the bug", "\x1b0wciwone\x1b").0, "fix one bug");
        assert_eq!(edited("fix the bug", "\x1b0wdaw").0, "fix bug");
        assert_eq!(edited("fix the bug", "\x1b0wD").0, "fix ");
        assert_eq!(edited("fix the bug", "\x1b0dfh").0, "e bug");
        assert_eq!(edited("fix the bug", "\x1b0d$").0, "");
        assert_eq!(edited("fix the bug", "\x1b03x").0, " the bug");
        assert_eq!(edited("fix the bug", "\x1b0rF").0, "Fix the bug");
        assert_eq!(edited("fix the bug", "\x1b03~").0, "FIX the bug");
        assert_eq!(edited("fix", "\x1b0iX\x1bAY\x1bIZ").0, "ZXfixY");
        // Yank/put, undo and redo.
        assert_eq!(edited("fix the bug", "\x1b0yw$p").0, "fix the bugfix ");
        assert_eq!(edited("fix the bug", "\x1b0dwu").0, "fix the bug");
        let mut editor = TextEditor::new("fix the bug");
        feed(&mut editor, "\x1b0dwdwu");
        assert_eq!(editor.value(), "the bug");
        editor.redo();
        assert_eq!(editor.value(), "bug");
        // A whole insert session is one undo step.
        assert_eq!(edited("", "abc def\x1bu").0, "");
        // Multi-line tasks: j/k keep the column, dd removes a line, o opens one.
        assert_eq!(edited("one\ntwo\nthree", "\x1bggjdd").0, "one\nthree");
        assert_eq!(edited("one\ntwo", "\x1bgg$j").1, 6);
        assert_eq!(edited("one", "\x1botwo\x1b").0, "one\ntwo");
        assert_eq!(edited("one\ntwo", "\x1bggJ").0, "one two");
        // Enter saves from either mode; Esc in normal mode cancels.
        let mut editor = TextEditor::new("x");
        assert_eq!(feed(&mut editor, "\n"), EditOutcome::Save);
        assert_eq!(feed(&mut editor, "\x1b\x1b"), EditOutcome::Cancel);
        // Esc+key delivered as Alt-key (tmux) still leaves insert mode.
        let mut editor = TextEditor::new("abc");
        editor.handle_key(event::KeyEvent::new(
            KeyCode::Char('0'),
            event::KeyModifiers::ALT,
        ));
        assert_eq!((editor.mode, editor.cursor), (EditMode::Normal, 0));
        // Cursor placement survives hard wrapping at the field width.
        let text: Vec<char> = "abcdef".chars().collect();
        assert_eq!(editor_rows(&text, 6, 3).1, (2, 0));
        assert_eq!(
            editor_rows(&text, 4, 3),
            (vec![vec!['a', 'b', 'c'], vec!['d', 'e', 'f']], (1, 1))
        );
    }
    #[test]
    fn custom_command_lines_split_without_a_shell() {
        let parsed = parse_command_line(
            r#"FOO=1 BAR="two words" claude --model opus --append-system-prompt 'be brief; ok' a\ b "q\"uote" """#,
        )
        .unwrap();
        assert_eq!(
            parsed.env,
            vec![
                ("FOO".into(), "1".into()),
                ("BAR".into(), "two words".into())
            ]
        );
        assert_eq!(
            parsed.argv,
            vec![
                "claude",
                "--model",
                "opus",
                "--append-system-prompt",
                "be brief; ok",
                "a b",
                "q\"uote",
                ""
            ]
        );
        assert_eq!(CustomCommand::from_json(&parsed.to_json()).unwrap(), parsed);
        for bad in [
            "cd x && claude",
            "claude | tee log",
            "claude; rm -rf x",
            "claude > out",
            "claude $(whoami)",
            "claude $HOME",
            "claude \"$HOME\"",
            "claude `id`",
            "claude 'unterminated",
            "AGENTDESK_AGENT_ID=9 claude",
            "FOO=1",
            "   ",
        ] {
            assert!(parse_command_line(bad).is_err(), "{bad}");
        }
        // `--flag=value` style arguments are not mistaken for environment variables.
        assert_eq!(
            parse_command_line("codex --model=o3").unwrap().argv,
            vec!["codex", "--model=o3"]
        );
        let mut command: Vec<String> = [
            "/opt/bin/claude",
            "-c",
            "--resume",
            "old",
            "--model",
            "x",
            "-r",
        ]
        .map(String::from)
        .to_vec();
        strip_claude_resume(&mut command);
        assert_eq!(command, vec!["/opt/bin/claude", "--model", "x"]);
        assert!(is_cli("/opt/bin/claude", "claude") && !is_cli("claude-wrapper", "claude"));
        assert_eq!(kind_backend("custom-codex"), "codex");
    }
    #[test]
    fn codex_hooks_replace_old_paths_in_place_and_keep_user_hooks() {
        let shim = std::path::Path::new("/data/micromanager/codex-hook");
        let settings = codex_hook_settings(shim).unwrap();
        let old = |path: &str, state: &str, event: &str| serde_json::json!({"hooks":[{"type":"command","command":format!("'{path}' hook {state} {event}")}]});
        let user = serde_json::json!({"hooks":[{"type":"command","command":"notify-send stop"}]});
        let mut value = serde_json::json!({"hooks":{
            "Stop":[user.clone(), old("/x/agentdesk/target/debug/agentdesk","idle","Stop"), old("/x/target/debug/micromanager","idle","Stop")],
            "Custom":[user.clone()]
        }});
        assert!(merge_codex_hooks(&mut value, &settings).unwrap());
        let stop = value["hooks"]["Stop"].as_array().unwrap();
        // The user's hook keeps slot 0; ours takes the first old slot; duplicates go.
        assert_eq!(stop.len(), 2);
        assert_eq!(stop[0], user);
        assert_eq!(
            stop[1]["hooks"][0]["command"],
            "'/data/micromanager/codex-hook' idle Stop"
        );
        assert_eq!(value["hooks"]["Custom"][0], user);
        assert_eq!(value["hooks"]["SessionStart"].as_array().unwrap().len(), 1);
        // A second install, e.g. after rebuilding to a new path, changes nothing.
        assert!(!merge_codex_hooks(&mut value, &settings).unwrap());
        assert!(is_own_codex_hook(
            "'/a b/micromanager' hook busy PreToolUse"
        ));
        assert!(!is_own_codex_hook("'/usr/bin/micromanager-notes' sync"));
        assert!(!is_own_codex_hook("notify-send stop"));
        assert!(merge_codex_hooks(&mut serde_json::json!({"hooks":[]}), &settings).is_err());
    }
    #[test]
    fn mid_turn_queued_prompt_keeps_turn_timer() {
        assert_eq!(iso_to_unix("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(iso_to_unix("2026-12-15T03:43:42.123Z"), Some(1797306222));
        assert_eq!(iso_to_unix("2000-02-29T12:00:00Z"), Some(951825600));
        assert_eq!(iso_to_unix("garbage"), None);
        let c = activity_db();
        c.execute_batch("ALTER TABLE agents ADD COLUMN pane TEXT DEFAULT ''")
            .unwrap();
        record_activity(
            &c,
            1,
            "busy",
            "UserPromptSubmit",
            &serde_json::Value::Null,
            100,
        )
        .unwrap();
        let dir = std::env::temp_dir().join(format!(
            "micromanager-queue-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let transcript = dir.join("t.jsonl");
        let now = iso_to_unix("2026-12-15T03:43:50Z").unwrap();
        std::fs::write(
            &transcript,
            "{\"type\":\"assistant\"}\n{\"type\":\"queue-operation\",\"operation\":\"enqueue\",\"timestamp\":\"2026-12-15T03:43:49.500Z\",\"content\":\"also fix tests\"}\n",
        )
        .unwrap();
        let payload =
            |prompt: &str| serde_json::json!({"transcript_path": transcript, "prompt": prompt});
        // Typed mid-turn: joins the running turn.
        assert!(prompt_joins_running_turn(
            &c,
            1,
            &payload("also fix tests"),
            now
        ));
        // A different prompt, a stale enqueue, or an idle agent starts a new turn.
        assert!(!prompt_joins_running_turn(&c, 1, &payload("other"), now));
        assert!(!prompt_joins_running_turn(
            &c,
            1,
            &payload("also fix tests"),
            now + 600
        ));
        record_activity(
            &c,
            1,
            "busy",
            "QueuedPrompt",
            &payload("also fix tests"),
            160,
        )
        .unwrap();
        let started: i64 = c
            .query_row("SELECT started FROM activity", [], |r| r.get(0))
            .unwrap();
        assert_eq!(started, 100, "queued prompt must not reset the timer");
        record_activity(&c, 1, "idle", "Stop", &serde_json::Value::Null, 200).unwrap();
        assert!(!prompt_joins_running_turn(
            &c,
            1,
            &payload("also fix tests"),
            now
        ));
        record_activity(
            &c,
            1,
            "busy",
            "UserPromptSubmit",
            &serde_json::Value::Null,
            300,
        )
        .unwrap();
        let started: i64 = c
            .query_row("SELECT started FROM activity", [], |r| r.get(0))
            .unwrap();
        assert_eq!(started, 300);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn cards_reorder_within_their_group_and_new_cards_go_last() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE agents(id INTEGER PRIMARY KEY,archived INTEGER DEFAULT 0,position INTEGER); INSERT INTO agents(id,archived) VALUES(1,0),(2,0),(3,0),(4,1),(5,1);").unwrap();
        let order = |c: &Connection| {
            c.prepare("SELECT id FROM agents ORDER BY archived,COALESCE(position,id),id")
                .unwrap()
                .query_map([], |r| r.get::<_, i64>(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect::<Vec<_>>()
        };
        assert!(move_agent(&c, 3, -1).unwrap());
        assert!(move_agent(&c, 3, -1).unwrap());
        assert_eq!(order(&c), vec![3, 1, 2, 4, 5]);
        assert!(!move_agent(&c, 3, -1).unwrap(), "top edge");
        assert!(
            !move_agent(&c, 2, 1).unwrap(),
            "active cards never cross into archived"
        );
        assert!(move_agent(&c, 5, -1).unwrap());
        assert_eq!(order(&c), vec![3, 1, 2, 5, 4]);
        // A newly created card (no position) lands after the ordered ones.
        c.execute("INSERT INTO agents(id,archived) VALUES(6,0)", [])
            .unwrap();
        assert_eq!(order(&c), vec![3, 1, 2, 6, 5, 4]);
        assert!(move_agent(&c, 6, -3).unwrap());
        assert_eq!(order(&c), vec![6, 1, 2, 3, 5, 4]);
    }
    #[test]
    fn ctrl_click_finds_only_web_links_under_the_pointer() {
        let line = "see https://example.com/a(b)c, and (http://x.io/y). done";
        assert_eq!(
            url_at(line, 4).as_deref(),
            Some("https://example.com/a(b)c")
        );
        assert_eq!(
            url_at(line, 25).as_deref(),
            Some("https://example.com/a(b)c")
        );
        assert_eq!(url_at(line, 36).as_deref(), Some("http://x.io/y"));
        assert_eq!(url_at(line, 48).as_deref(), Some("http://x.io/y"));
        assert_eq!(
            url_at(line, 35),
            None,
            "the ( before the URL is not part of it"
        );
        assert_eq!(url_at(line, 49), None, "trailing ). is not part of the URL");
        assert_eq!(url_at(line, 0), None);
        assert_eq!(
            url_at(line, 29),
            None,
            "trailing comma is not part of the URL"
        );
        assert_eq!(
            url_at("│ https://a.b/c │", 4).as_deref(),
            Some("https://a.b/c")
        );
        assert_eq!(
            url_at("go to HTTPS://Example.com now", 8).as_deref(),
            Some("HTTPS://Example.com")
        );
        assert_eq!(url_at("ftp://x.y/z", 3), None);
        assert_eq!(web_link("https://claude.ai/x"), Some("https://claude.ai/x"));
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "vscode://x",
            "https://",
            "https:///x",
            "https://a b",
            "",
        ] {
            assert_eq!(web_link(bad), None, "{bad}");
        }
    }
    #[test]
    fn wrapped_urls_resolve_from_either_row() {
        // Width 10: "go https://ab.cd/efgh ok" wraps over three rows starting at row 5.
        let lines = ["prompt", "go https://ab.cd/efgh ok", "next"];
        let full = Some("https://ab.cd/efgh".to_string());
        assert_eq!(url_in_joined(&lines, 4, 10, 5, 5), full);
        assert_eq!(
            url_in_joined(&lines, 4, 10, 2, 6),
            full,
            "click on the wrapped part"
        );
        assert_eq!(url_in_joined(&lines, 4, 10, 0, 7), full);
        assert_eq!(url_in_joined(&lines, 4, 10, 2, 8), None);
        assert_eq!(url_in_joined(&lines, 4, 10, 1, 4), None);
    }
    #[test]
    fn unchanged_sidebar_width_does_not_write() {
        let path = std::env::temp_dir().join(format!("mm-width-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let c = Connection::open(&path).unwrap();
        c.execute_batch(
            "PRAGMA journal_mode=WAL; CREATE TABLE preferences(key TEXT PRIMARY KEY, value)",
        )
        .unwrap();
        let watcher = Connection::open(&path).unwrap();
        let version = || {
            watcher
                .query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))
                .unwrap()
        };
        save_width(&c, "left", 30).unwrap();
        let before = version();
        save_width(&c, "left", 30).unwrap();
        assert_eq!(version(), before, "same width must not commit a change");
        save_width(&c, "left", 32).unwrap();
        assert_ne!(version(), before);
        let width: i64 = c
            .query_row("SELECT value FROM preferences WHERE key='left'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(width, 32);
        drop((c, watcher));
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }
    #[test]
    fn esc_interrupt_in_transcript_ends_the_turn() {
        let dir = std::env::temp_dir().join(format!("mm-interrupt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("t.jsonl");
        let started = iso_to_unix("2026-12-15T10:00:00Z").unwrap();
        let prompt = r#"{"type":"user","timestamp":"2026-12-15T10:00:00.100Z","message":{"role":"user","content":"do it"}}"#;
        let tool = r#"{"type":"assistant","timestamp":"2026-12-15T10:00:03Z","message":{"content":[{"type":"tool_use"}]}}"#;
        let result = r#"{"type":"user","timestamp":"2026-12-15T10:00:05Z","message":{"content":[{"type":"tool_result","content":"ok"}]}}"#;
        let interrupt = r#"{"type":"user","timestamp":"2026-12-15T10:00:09Z","message":{"role":"user","content":[{"type":"text","text":"[Request interrupted by user]"}]}}"#;
        let tool_interrupt = r#"{"type":"user","timestamp":"2026-12-15T10:00:09Z","message":{"content":[{"type":"text","text":"[Request interrupted by user for tool use]"}]}}"#;
        let meta = r#"{"type":"system","timestamp":"2026-12-15T10:00:10Z"}"#;
        let check = |lines: &[&str], started: i64| {
            std::fs::write(&file, lines.join("\n") + "\n").unwrap();
            turn_was_interrupted(&file, started)
        };
        assert!(!check(&[prompt, tool, result], started), "still working");
        assert!(check(&[prompt, tool, interrupt], started));
        assert!(
            check(&[prompt, tool, result, tool_interrupt, meta], started),
            "trailing non-conversation entries are skipped"
        );
        assert!(
            !check(&[prompt, interrupt, tool], started),
            "work resumed after the marker"
        );
        assert!(
            !check(&[interrupt], started + 60),
            "an interrupt from an earlier turn"
        );
        assert!(!turn_was_interrupted(&dir.join("missing.jsonl"), started));
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn sidebar_widths_collapse_and_expand_readably() {
        assert_eq!(sidebar_width(22, "left", 200, false), SLIM_WIDTH);
        assert_eq!(sidebar_width(22, "left", 200, true), 32, "readable minimum");
        assert_eq!(sidebar_width(36, "right", 200, true), 46);
        assert_eq!(
            sidebar_width(60, "right", 200, true),
            60,
            "a wider saved width is kept"
        );
        assert_eq!(
            sidebar_width(22, "left", 50, true),
            22,
            "45% cap never shrinks below saved"
        );
        assert_eq!(
            sidebar_width(10, "left", 40, true),
            18,
            "capped at 45% of a narrow window"
        );
        assert!(sidebar_width(1, "left", 2, true) > SLIM_WIDTH);
    }
    #[test]
    fn queued_task_is_checked_off_when_its_turn_ends() {
        let c = activity_db();
        let null = serde_json::Value::Null;
        c.execute_batch("INSERT INTO tasks(id,agent,text) VALUES(10,1,'sent'),(11,1,'other');")
            .unwrap();
        let done = |c: &Connection, id: i64| -> bool {
            c.query_row("SELECT done FROM tasks WHERE id=?", [id], |r| r.get(0))
                .unwrap()
        };
        // The queue submits task 10: its turn ends with Stop, so it is checked off.
        record_activity(&c, 1, "busy", "UserPromptSubmit", &null, 100).unwrap();
        c.execute("UPDATE activity SET sent_task=10 WHERE agent=1", [])
            .unwrap();
        record_activity(&c, 1, "busy", "PreToolUse", &null, 101).unwrap();
        record_activity(&c, 1, "busy", "UserPromptSubmit", &null, 102).unwrap();
        assert!(!done(&c, 10), "still running");
        record_activity(&c, 1, "idle", "Stop", &null, 103).unwrap();
        assert!(done(&c, 10) && !done(&c, 11));
        // The next turn, started by the user, completes nothing.
        record_activity(&c, 1, "busy", "UserPromptSubmit", &null, 104).unwrap();
        record_activity(&c, 1, "idle", "Stop", &null, 105).unwrap();
        assert!(!done(&c, 11));
        // An interrupted turn leaves its queued task open.
        c.execute("UPDATE activity SET sent_task=11 WHERE agent=1", [])
            .unwrap();
        record_activity(&c, 1, "idle", "Interrupted", &null, 106).unwrap();
        record_activity(&c, 1, "busy", "UserPromptSubmit", &null, 107).unwrap();
        record_activity(&c, 1, "idle", "Stop", &null, 108).unwrap();
        assert!(!done(&c, 11));
        // A reference to another agent's task never completes it.
        c.execute_batch("INSERT INTO tasks(id,agent,text) VALUES(12,2,'foreign'); UPDATE activity SET sent_task=12 WHERE agent=1;").unwrap();
        record_activity(&c, 1, "idle", "Stop", &null, 109).unwrap();
        assert!(!done(&c, 12));
    }
    #[test]
    fn home_paths_are_shortened_with_tilde() {
        let home = env::var("HOME").unwrap();
        assert_eq!(tilde(&format!("{home}/code/app")), "~/code/app");
        assert_eq!(tilde(&home), "~");
        assert_eq!(tilde(&format!("{home}x/app")), format!("{home}x/app"));
        assert_eq!(tilde("/opt/app"), "/opt/app");
    }
    #[test]
    fn clipboard_prefers_platform_tool() {
        let only = |tools: &'static [&'static str]| move |p: &str| tools.contains(&p);
        assert_eq!(
            clipboard_command(only(&["pbcopy", "xclip"]), false),
            Some("pbcopy")
        );
        assert_eq!(
            clipboard_command(only(&["wl-copy", "xclip"]), true),
            Some("wl-copy")
        );
        assert_eq!(
            clipboard_command(only(&["wl-copy", "xclip"]), false),
            Some("xclip -selection clipboard")
        );
        assert_eq!(
            clipboard_command(only(&["xsel"]), true),
            Some("xsel --clipboard --input")
        );
        assert_eq!(clipboard_command(only(&[]), true), None);
    }
    #[test]
    fn fuzzy_search_matches_like_fzf() {
        // Subsequence, smart case, and every space-separated term required.
        assert!(fuzzy_match("MicroManager · fix resume", "mmfix").is_some());
        assert!(fuzzy_match("MicroManager · fix resume", "fix micro").is_some());
        assert!(fuzzy_match("MicroManager · fix resume", "Micro").is_some());
        assert!(fuzzy_match("micromanager · fix resume", "Micro").is_none());
        assert!(fuzzy_match("MicroManager · fix resume", "xyz").is_none());
        assert!(fuzzy_match("abc", "cab").is_none());
        let (_, positions) = fuzzy_match("abusedesk · Claude", "abd").unwrap();
        assert_eq!(positions, vec![0, 1, 5]);
        // Tight, word-start matches outrank scattered ones; ties keep recency order.
        let items = vec![
            "a_r_e_s_u_m_e scattered".to_string(),
            "project · resume work".to_string(),
            "other · nothing".to_string(),
            "older · resume work".to_string(),
        ];
        let ranked = fuzzy_filter(&items, "resume");
        assert_eq!(
            ranked.iter().map(|r| r.0).collect::<Vec<_>>(),
            vec![1, 3, 0]
        );
        assert_eq!(fuzzy_filter(&items, "").len(), 4);
        assert_eq!(fuzzy_filter(&items, "  ")[0].0, 0);
    }
    #[test]
    fn saved_session_metadata_filters_directory_and_reads_tail_titles() {
        let root = std::env::temp_dir().join(format!(
            "micromanager-session-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let expected = std::fs::canonicalize(&root).unwrap();
        let id = "12345678-1234-1234-1234-123456789abc";
        let file = root.join(format!("{id}.jsonl"));
        let first = serde_json::json!({"type":"user","cwd":expected.to_str().unwrap(),"message":{"content":"Resume fixture prompt"}});
        let huge = serde_json::json!({"type":"assistant","message":{"content":"x".repeat(100000)}});
        let title =
            serde_json::json!({"type":"custom-title","customTitle":"Named saved conversation"});
        std::fs::write(&file, format!("{first}\n{huge}\n{title}\n")).unwrap();
        let session = session_metadata(&file, Some((&expected, "")))
            .unwrap()
            .unwrap();
        assert_eq!(session.id, id);
        assert_eq!(session.title, "Named saved conversation");
        assert_eq!(session.directory, expected.to_str().unwrap());
        assert!(
            session_metadata(&file, Some((&root.join("other"), "")))
                .unwrap()
                .is_none()
        );
        // Import mode accepts any project and reports the recorded cwd.
        let imported = session_metadata(&file, None).unwrap().unwrap();
        assert_eq!(imported.directory, expected.to_str().unwrap());
        // Import mode skips sessions whose directory no longer exists.
        let gone = root.join(format!("{}.jsonl", "abcdef01-1234-1234-1234-123456789abc"));
        let missing = serde_json::json!({"type":"user","cwd":root.join("deleted").to_str().unwrap(),"message":{"content":"Old"}});
        std::fs::write(&gone, format!("{missing}\n")).unwrap();
        assert!(session_metadata(&gone, None).unwrap().is_none());
        assert!(!valid_session_id("../../bad --print"));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn lifecycle_records_native_id_for_exact_archived_restore() {
        let c = activity_db();
        let native = "12345678-1234-1234-1234-123456789abc";
        record_activity(
            &c,
            1,
            "idle",
            "SessionStart",
            &serde_json::json!({"session_id":native}),
            100,
        )
        .unwrap();
        assert_eq!(
            c.query_row(
                "SELECT native_id FROM resume_sessions WHERE agent=1",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            native
        );
    }
    #[test]
    fn deleting_archive_removes_owned_data_and_refuses_live_agents() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE agents(id INTEGER PRIMARY KEY,archived INTEGER);CREATE TABLE tasks(agent INTEGER,text TEXT);CREATE TABLE groups(agent INTEGER);CREATE TABLE activity(agent INTEGER);CREATE TABLE resume_sessions(agent INTEGER,native_id TEXT);INSERT INTO agents VALUES(1,1),(2,0);INSERT INTO tasks VALUES(1,'old task'),(2,'live task');INSERT INTO groups VALUES(1),(2);INSERT INTO activity VALUES(1),(2);").unwrap();
        assert!(delete_archived(&c, 2).is_err());
        delete_archived(&c, 1).unwrap();
        for table in ["agents", "tasks", "groups", "activity"] {
            let count: i64 = c
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(count, 1);
        }
        assert_eq!(
            c.query_row("SELECT text FROM tasks", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "live task"
        );
    }
    #[test]
    fn reconciliation_ignores_pending_and_recovers_owned_live_agents() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE agents(id INTEGER PRIMARY KEY,pane TEXT,win TEXT,archived INTEGER,status TEXT); CREATE TABLE groups(agent INTEGER PRIMARY KEY,collapsed INTEGER); INSERT INTO agents VALUES(1,'','',0,'unknown'); INSERT INTO agents VALUES(2,'%1','@1',1,'exited'); INSERT INTO agents VALUES(3,'%1','@1',1,'exited');").unwrap();
        reconcile_snapshot(&c, "%1|@1|0|2|agent").unwrap();
        let archived = |id| {
            c.query_row("SELECT archived FROM agents WHERE id=?", [id], |r| {
                r.get::<_, bool>(0)
            })
            .unwrap()
        };
        assert!(!archived(1), "Pending creation is not an exit");
        assert!(!archived(2), "A live owned pane must be recovered");
        assert!(
            archived(3),
            "Reused tmux IDs cannot revive an unrelated row"
        );
        reconcile_snapshot(&c, "%1|@1|0||agent").unwrap();
        assert!(
            !archived(2),
            "A temporarily absent marker is not evidence of exit"
        );
        reconcile_snapshot(&c, "%1|@1|1|2|agent").unwrap();
        assert!(archived(2), "A confirmed dead pane must archive");
    }
    #[test]
    fn activity_tracks_turns_without_resetting_timer_on_tool_calls() {
        let c = activity_db();
        record_activity(
            &c,
            1,
            "busy",
            "UserPromptSubmit",
            &serde_json::Value::Null,
            100,
        )
        .unwrap();
        let payload = serde_json::json!({"tool_name":"Bash","tool_input":{"command":"cargo test"},"tool_use_id":"one"});
        record_activity(&c, 1, "busy", "PreToolUse", &payload, 110).unwrap();
        let snapshot: (i64, String, bool) = c
            .query_row("SELECT started,last_tool,running FROM activity", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        assert_eq!(snapshot, (100, "Bash: cargo test".into(), true));
        record_activity(&c, 1, "busy", "PostToolUse", &payload, 115).unwrap();
        assert!(
            !c.query_row("SELECT running FROM activity", [], |r| r.get::<_, bool>(0))
                .unwrap()
        );
        record_activity(&c, 1, "waiting", "PermissionRequest", &payload, 120).unwrap();
        assert_eq!(
            c.query_row("SELECT started FROM activity", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            100
        );
        record_activity(&c, 1, "idle", "Stop", &serde_json::Value::Null, 140).unwrap();
        assert_eq!(
            c.query_row("SELECT started FROM activity", [], |r| r
                .get::<_, Option<i64>>(0))
                .unwrap(),
            None
        );
        record_activity(
            &c,
            1,
            "busy",
            "UserPromptSubmit",
            &serde_json::Value::Null,
            200,
        )
        .unwrap();
        assert_eq!(
            c.query_row("SELECT last_tool FROM activity", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            ""
        );
        assert_eq!(elapsed(Some(200), 265), "1:05");
        assert_eq!(elapsed(Some(200), 3801), "1:00:01");
    }
    #[test]
    fn summaries_avoid_file_contents_and_handle_codex_commands() {
        assert_eq!(
            tool_summary(
                &serde_json::json!({"tool_name":"Write","tool_input":{"file_path":"src/main.rs","content":"private file contents"}})
            ),
            "Write: src/main.rs"
        );
        assert_eq!(
            tool_summary(
                &serde_json::json!({"tool_name":"Bash","tool_input":{"command":["cargo","test"]}})
            ),
            "Bash: cargo test"
        );
        assert_eq!(status_color("busy", false), Color::Yellow);
        assert_eq!(status_color("idle", false), Color::Green);
        assert_eq!(status_color("busy", true), Color::LightBlue);
    }
    #[test]
    fn strips_terminal_control_injection_but_keeps_multiline_text() {
        assert_eq!(
            clean_text("hello\u{1b}[201~\r\nworld\t!\0"),
            "hello[201~\nworld\t!"
        );
    }
    #[test]
    fn shell_paths_are_quoted() {
        assert_eq!(shell_quote("/tmp/a'b $(x)"), "'/tmp/a'\"'\"'b $(x)'");
    }
    #[test]
    fn refuses_unknown_busy_and_archived_before_touching_tmux() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE agents(id INTEGER PRIMARY KEY,pane TEXT,win TEXT,status TEXT,archived INTEGER); CREATE TABLE tasks(id INTEGER PRIMARY KEY,agent INTEGER,text TEXT); INSERT INTO agents VALUES(1,'%1','@1','unknown',0); INSERT INTO tasks VALUES(1,1,'do work');").unwrap();
        for state in ["unknown", "busy", "waiting"] {
            c.execute("UPDATE agents SET status=?", [state]).unwrap();
            assert!(stage(&c, 1).unwrap_err().to_string().contains(state));
        }
        c.execute("UPDATE agents SET status='idle',archived=1", [])
            .unwrap();
        assert!(stage(&c, 1).is_err());
    }
}
