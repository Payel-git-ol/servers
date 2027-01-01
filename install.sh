#!/bin/sh
# Install the latest servers binary for Linux x86_64 and add it to PATH.
#   curl -fsSL https://github.com/Payel-git-ol/servers/releases/latest/download/install.sh | sh
# Environment overrides:
#   VERSION=latest|vX.Y.Z   release tag to install
#   INSTALL_DIR=~/.local/bin directory for the binary
#   BINARY_PATH=/path       install a local file instead of downloading

set -eu

REPO="Payel-git-ol/servers"
ASSET="servers-linux-x86_64"
VERSION="${VERSION:-latest}"
INSTALL_DIR="${INSTALL_DIR:-${XDG_BIN_HOME:-$HOME/.local/bin}}"

case "$(uname -s)" in
    Linux) ;;
    *) echo "error: this installer supports Linux only (use install.ps1 on Windows)" >&2; exit 1 ;;
esac
case "$(uname -m)" in
    x86_64|amd64) ;;
    *) echo "error: no prebuilt binary for this architecture ($(uname -m))" >&2; exit 1 ;;
esac

if [ "$VERSION" = "latest" ]; then
    BASE_URL="https://github.com/$REPO/releases/latest/download"
else
    case "$VERSION" in
        v*) TAG="$VERSION" ;;
        *) TAG="v$VERSION" ;;
    esac
    BASE_URL="https://github.com/$REPO/releases/download/$TAG"
fi

TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/servers-install.XXXXXX")"
trap 'rm -rf "$TMP_DIR"' EXIT HUP INT TERM

download() {
    url="$1"
    dest="$2"
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL --retry 3 -o "$dest" "$url"
    elif command -v wget >/dev/null 2>&1; then
        wget -q -O "$dest" "$url"
    else
        echo "error: curl or wget is required" >&2
        exit 1
    fi
}

BIN="$TMP_DIR/$ASSET"
if [ -n "${BINARY_PATH:-}" ]; then
    if [ ! -f "$BINARY_PATH" ]; then
        echo "error: binary not found: $BINARY_PATH" >&2
        exit 1
    fi
    cp "$BINARY_PATH" "$BIN"
else
    echo "Downloading $BASE_URL/$ASSET ..."
    download "$BASE_URL/$ASSET" "$BIN"

    SUMS="$TMP_DIR/SHA256SUMS"
    if ! download "$BASE_URL/SHA256SUMS" "$SUMS"; then
        echo "error: could not download SHA256SUMS from $BASE_URL/SHA256SUMS" >&2
        exit 1
    fi
    EXPECTED="$(awk -v f="$ASSET" '$2 == f || $2 == ("*" f) { print $1; exit }' "$SUMS")"
    if [ -z "$EXPECTED" ]; then
        echo "error: no checksum for $ASSET in SHA256SUMS" >&2
        exit 1
    fi
    if command -v sha256sum >/dev/null 2>&1; then
        ACTUAL="$(sha256sum "$BIN" | awk '{print $1}')"
    elif command -v shasum >/dev/null 2>&1; then
        ACTUAL="$(shasum -a 256 "$BIN" | awk '{print $1}')"
    else
        echo "error: sha256sum or shasum is required to verify the download" >&2
        exit 1
    fi
    if [ "$ACTUAL" != "$EXPECTED" ]; then
        echo "error: checksum mismatch for $ASSET (expected $EXPECTED, got $ACTUAL)" >&2
        exit 1
    fi
fi

mkdir -p "$INSTALL_DIR"
TARGET="$INSTALL_DIR/servers"
STAGED="$INSTALL_DIR/.servers-install.tmp"
cp "$BIN" "$STAGED"
chmod 755 "$STAGED"
mv -f "$STAGED" "$TARGET"
echo "Installed servers to $TARGET"

# Persist PATH for the user's shell (idempotent, marker-guarded).
add_path_block() {
    profile="$1"
    shell_kind="$2"
    [ -f "$profile" ] || [ "$shell_kind" = "bash" ] || return 0
    if grep -qs "# >>> servers >>>" "$profile"; then
        return 0
    fi
    if [ "$shell_kind" = "fish" ]; then
        mkdir -p "$(dirname "$profile")"
        printf '\n# >>> servers >>>\nfish_add_path %s\n# <<< servers <<<\n' "$INSTALL_DIR" >> "$profile"
    else
        [ -f "$profile" ] || : > "$profile"
        cat >> "$profile" <<EOF

# >>> servers >>>
case ":\$PATH:" in
  *":$INSTALL_DIR:"*) ;;
  *) export PATH="$INSTALL_DIR:\$PATH" ;;
esac
# <<< servers <<<
EOF
    fi
    echo "Added $INSTALL_DIR to PATH in $profile"
}

SHELL_NAME="$(basename "${SHELL:-sh}")"
case "$SHELL_NAME" in
    zsh)
        add_path_block "$HOME/.zshrc" zsh
        ;;
    fish)
        add_path_block "${XDG_CONFIG_HOME:-$HOME/.config}/fish/config.fish" fish
        ;;
    *)
        add_path_block "$HOME/.bashrc" bash
        if [ -f "$HOME/.profile" ]; then
            add_path_block "$HOME/.profile" sh
        fi
        ;;
esac

case ":$PATH:" in
    *":$INSTALL_DIR:"*) ;;
    *) echo "Restart your shell or run: export PATH=\"$INSTALL_DIR:\$PATH\"" ;;
esac
if ! "$TARGET" agents --install-skill; then
    echo "servers installed but skill installation failed. Retry with 'servers agents --install-skill'." >&2
    exit 1
fi
echo "Run 'servers help' to get started."
