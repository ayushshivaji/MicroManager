#!/bin/sh
# Micromanager installer for macOS and Linux.
#
#   curl -fsSL https://github.com/ayushshivaji/MicroManager/releases/latest/download/install.sh | sh
#
# Safe to run repeatedly: it installs when missing, upgrades when a newer release
# exists, and does nothing when already up to date. It never deletes user data.
#
# Options (or environment variables):
#   --version vX.Y.Z   MICROMANAGER_VERSION       install a specific release
#   --dir PATH         MICROMANAGER_INSTALL_DIR   install location (default ~/.local/bin)
#   --force                                       reinstall even if up to date
#   --no-deps                                     do not install tmux or clipboard tools
#   --yes                                         answer prompts with the default
set -eu

REPO_RELEASES="${MICROMANAGER_BASE_URL:-https://github.com/ayushshivaji/MicroManager/releases}"
VERSION="${MICROMANAGER_VERSION:-}"
INSTALL_DIR="${MICROMANAGER_INSTALL_DIR:-$HOME/.local/bin}"
FORCE=0
DEPS=1
ASSUME_YES=0
MARKER="# added by the micromanager installer"

say() { printf '%s\n' "micromanager: $*"; }
warn() { printf '%s\n' "micromanager: warning: $*" >&2; }
die() {
    printf '%s\n' "micromanager: error: $*" >&2
    exit 1
}
have() { command -v "$1" >/dev/null 2>&1; }

while [ $# -gt 0 ]; do
    case "$1" in
        --version) [ $# -ge 2 ] || die "--version needs a value"; VERSION="$2"; shift 2 ;;
        --version=*) VERSION="${1#*=}"; shift ;;
        --dir) [ $# -ge 2 ] || die "--dir needs a value"; INSTALL_DIR="$2"; shift 2 ;;
        --dir=*) INSTALL_DIR="${1#*=}"; shift ;;
        --force) FORCE=1; shift ;;
        --no-deps) DEPS=0; shift ;;
        --yes | -y) ASSUME_YES=1; shift ;;
        -h | --help) sed -n '2,16p' "$0" 2>/dev/null || true; exit 0 ;;
        *) die "unknown option: $1" ;;
    esac
done
case "$VERSION" in "" | v*) ;; *) VERSION="v$VERSION" ;; esac

# ---- platform -------------------------------------------------------------
os=$(uname -s)
arch=$(uname -m)
case "$arch" in
    x86_64 | amd64) arch=x86_64 ;;
    arm64 | aarch64) arch=aarch64 ;;
    *) die "unsupported CPU architecture: $arch" ;;
esac
case "$os" in
    Darwin) target="$arch-apple-darwin" ;;
    Linux) target="$arch-unknown-linux-musl" ;;
    *) die "unsupported operating system: $os (macOS and Linux are supported)" ;;
esac

# ---- helpers --------------------------------------------------------------
download() { # url destination
    if have curl; then
        curl -fsSL --retry 3 -o "$2" "$1"
    elif have wget; then
        wget -q -O "$2" "$1"
    else
        die "curl or wget is required"
    fi
}

sha256_of() {
    if have shasum; then
        shasum -a 256 "$1" | cut -d' ' -f1
    elif have sha256sum; then
        sha256sum "$1" | cut -d' ' -f1
    else
        die "shasum or sha256sum is required to verify the download"
    fi
}

# Exit status 0 when version $1 is newer than $2 (both X.Y.Z, optional leading v).
version_gt() {
    awk -v a="${1#v}" -v b="${2#v}" 'BEGIN {
        n = split(a, x, "."); m = split(b, y, ".")
        for (i = 1; i <= (n > m ? n : m); i++) {
            if (x[i] + 0 > y[i] + 0) exit 0
            if (x[i] + 0 < y[i] + 0) exit 1
        }
        exit 1
    }'
}

as_root() {
    if [ "$(id -u)" -eq 0 ]; then
        "$@"
    elif have sudo; then
        say "running: sudo $*"
        sudo "$@"
    else
        die "need root to run: $* (install sudo or rerun as root)"
    fi
}

# Answer from the terminal even when this script is piped into sh.
ask() { # question -> status 0 for yes (default no)
    [ "$ASSUME_YES" -eq 1 ] && return 1
    [ -r /dev/tty ] || return 1
    printf 'micromanager: %s [y/N] ' "$1" >/dev/tty
    read -r reply </dev/tty || return 1
    case "$reply" in y | Y | yes | YES) return 0 ;; *) return 1 ;; esac
}

install_packages() { # package names (same on every manager used here)
    if [ "$os" = Darwin ]; then
        have brew || die "Homebrew is needed to install $*: see https://brew.sh, then rerun this installer"
        brew install "$@"
    elif have apt-get; then
        as_root apt-get update -qq >/dev/null && DEBIAN_FRONTEND=noninteractive as_root apt-get install -y -qq "$@" >/dev/null
    elif have dnf; then
        as_root dnf install -y -q "$@"
    elif have yum; then
        as_root yum install -y -q "$@"
    elif have pacman; then
        as_root pacman -S --noconfirm --needed "$@"
    elif have zypper; then
        as_root zypper --non-interactive install "$@"
    elif have apk; then
        as_root apk add --no-cache "$@"
    else
        return 1
    fi
}

# ---- dependencies ---------------------------------------------------------
if [ "$DEPS" -eq 1 ]; then
    if have tmux; then
        say "tmux found: $(tmux -V)"
    else
        say "installing tmux"
        install_packages tmux || die "could not find a package manager; install tmux 3.x and rerun"
    fi
    if [ "$os" = Linux ] && ! have xclip && ! have xsel && ! have wl-copy; then
        if [ -n "${WAYLAND_DISPLAY:-}" ]; then
            install_packages wl-clipboard || warn "install wl-clipboard to copy to the system clipboard"
        elif [ -n "${DISPLAY:-}" ]; then
            install_packages xclip || warn "install xclip to copy to the system clipboard"
        fi
    fi
fi

# ---- version check --------------------------------------------------------
if [ -n "$VERSION" ]; then
    base="$REPO_RELEASES/download/$VERSION"
else
    base="$REPO_RELEASES/latest/download"
fi
tmp=$(mktemp -d 2>/dev/null || mktemp -d -t micromanager)
trap 'rm -rf "$tmp"' EXIT INT TERM

download "$base/VERSION" "$tmp/VERSION" || die "could not reach $base (no release yet?)"
wanted=$(tr -d ' \r\n' <"$tmp/VERSION")
wanted="v${wanted#v}"

binary="$INSTALL_DIR/micromanager"
installed=""
if [ -x "$binary" ]; then
    installed=$("$binary" --version 2>/dev/null | awk '{print $2}') || installed=""
    [ -n "$installed" ] && installed="v${installed#v}"
fi

if [ "$FORCE" -eq 0 ] && [ -n "$installed" ]; then
    if [ "$installed" = "$wanted" ]; then
        say "micromanager $installed is already installed and up to date ($binary)"
        exit 0
    fi
    if [ -z "$VERSION" ] && version_gt "$installed" "$wanted"; then
        say "installed $installed is newer than the latest release $wanted; leaving it (use --force to replace)"
        exit 0
    fi
fi

# ---- download, verify, install --------------------------------------------
asset="micromanager-$target.tar.gz"
say "downloading micromanager $wanted for $target"
download "$base/$asset" "$tmp/$asset" || die "no build for $target in release $wanted"
download "$base/$asset.sha256" "$tmp/$asset.sha256" || die "missing checksum for $asset"
expected=$(cut -d' ' -f1 <"$tmp/$asset.sha256")
actual=$(sha256_of "$tmp/$asset")
if [ -z "$expected" ] || [ "$expected" != "$actual" ]; then
    die "checksum mismatch for $asset; nothing was installed"
fi

tar -xzf "$tmp/$asset" -C "$tmp"
[ -f "$tmp/micromanager" ] || die "archive does not contain the micromanager binary"
mkdir -p "$INSTALL_DIR"
# Stage beside the destination so the final rename is atomic, even over a running binary.
cp "$tmp/micromanager" "$binary.new"
chmod 755 "$binary.new"
mv -f "$binary.new" "$binary"

if [ -n "$installed" ] && [ "$installed" != "$wanted" ]; then
    say "upgraded $installed -> $wanted"
else
    say "installed micromanager $wanted to $binary"
fi

# ---- PATH -----------------------------------------------------------------
case ":$PATH:" in
    *":$INSTALL_DIR:"*) on_path=1 ;;
    *) on_path=0 ;;
esac
if [ "$on_path" -eq 0 ]; then
    case "$(basename "${SHELL:-sh}")" in
        zsh) rc="$HOME/.zshrc"; line="export PATH=\"$INSTALL_DIR:\$PATH\"" ;;
        bash)
            if [ "$os" = Darwin ]; then rc="$HOME/.bash_profile"; else rc="$HOME/.bashrc"; fi
            line="export PATH=\"$INSTALL_DIR:\$PATH\""
            ;;
        fish) rc="$HOME/.config/fish/config.fish"; line="fish_add_path \"$INSTALL_DIR\"" ;;
        *) rc="$HOME/.profile"; line="export PATH=\"$INSTALL_DIR:\$PATH\"" ;;
    esac
    if [ -f "$rc" ] && grep -F "$MARKER" "$rc" >/dev/null 2>&1; then
        : # already added by an earlier run
    else
        mkdir -p "$(dirname "$rc")"
        printf '\n%s\n%s\n' "$MARKER" "$line" >>"$rc"
        say "added $INSTALL_DIR to PATH in $rc (open a new terminal to pick it up)"
    fi
fi

# ---- running workspace ----------------------------------------------------
# Reload sidebars and the coordinator with the new binary; agents keep running.
# Only a workspace whose sidebars run this exact binary is touched: installing a
# second copy elsewhere (--dir) must never take over a workspace using another one.
if have tmux; then
    for socket in micromanager agentdesk; do
        if tmux -L "$socket" list-panes -s -t =agents -F '#{pane_start_command}' 2>/dev/null | grep -F "$binary" >/dev/null; then
            if "$binary" refresh >/dev/null 2>&1; then
                say "reloaded the running workspace (agents were not restarted)"
            else
                warn "run 'micromanager refresh' to reload the running workspace"
            fi
        fi
    done
fi

# ---- agent CLIs -----------------------------------------------------------
if ! have claude && ! have codex; then
    say "no agent CLI found. Micromanager runs Claude Code and/or Codex:"
    say "  Claude Code: curl -fsSL https://claude.ai/install.sh | bash"
    say "  Codex:       npm install -g @openai/codex"
    if have bash && ask "Install Claude Code now with its official installer?"; then
        download https://claude.ai/install.sh "$tmp/claude-install.sh" && bash "$tmp/claude-install.sh"
    fi
fi

say "done. Start it with: micromanager"
