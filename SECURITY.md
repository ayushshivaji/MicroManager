# Security policy

## Reporting a vulnerability

Please **do not open a public issue** for security problems. Report them privately through GitHub: open the repository's **Security** tab and choose **Report a vulnerability** ([direct link](https://github.com/ayushshivaji/MicroManager/security/advisories/new)).

Include what you found, how to reproduce it, and the impact you expect. You can expect an acknowledgement within a week. Once a fix is released, the advisory is published with credit to you unless you prefer otherwise.

## Supported versions

Only the latest release receives security fixes. Upgrade by re-running the installer.

## Scope

Micromanager launches agent CLIs, installs lifecycle hooks, and pastes text into terminals, so these are especially relevant:

- Commands executed with arguments or text that the user did not choose, including any path where terminal output or transcript content is executed or submitted.
- Hook entries written to Claude Code or Codex configuration that could run unintended commands.
- Tasks submitted to an agent without the explicit queue confirmation.
- The installer (`install.sh`): download, checksum verification, privilege use, and files it modifies.
- Exposure of local data (tasks, conversation IDs) to other users on the machine.

Vulnerabilities in Claude Code, Codex or tmux themselves should be reported to their maintainers.
