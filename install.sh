#!/bin/sh
# Installs europenny for the current user on Linux or macOS. No root needed.
#   curl -fsSL https://raw.githubusercontent.com/pmb0ss/europenny/main/install.sh | sh
# Downloads the archive of the latest release, checks it against SHA256SUMS and
# puts the program into ~/.local/bin. It edits no shell profile.
#   --dry-run              download and check, install nothing
#   EUROPENNY_INSTALL_DIR  another folder for the program
#   EUROPENNY_BASE_URL     where the release files are: a URL or a local folder
set -eu

REPO=https://github.com/pmb0ss/europenny

fail() {
    echo "europenny install: $*" >&2
    exit 1
}

target() {
    case "$(uname -s) $(uname -m)" in
        "Linux x86_64" | "Linux amd64") echo x86_64-unknown-linux-gnu ;;
        "Darwin arm64" | "Darwin aarch64") echo aarch64-apple-darwin ;;
        "Darwin x86_64") echo x86_64-apple-darwin ;;
    esac
}

fetch() { # name, file to write
    case "$BASE" in
        http://* | https://*) curl -fsSL "$BASE/$1" -o "$2" ;;
        *) cp "$BASE/$1" "$2" ;;
    esac
}

sha256() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d ' ' -f 1
    else
        shasum -a 256 "$1" | cut -d ' ' -f 1
    fi
}

main() {
    dry=
    for a in "$@"; do
        case "$a" in
            --dry-run) dry=1 ;;
            *) fail "unknown argument $a (known: --dry-run)" ;;
        esac
    done
    BASE=${EUROPENNY_BASE_URL:-$REPO/releases/latest/download}
    dir=${EUROPENNY_INSTALL_DIR:-$HOME/.local/bin}
    t=$(target)
    [ -n "$t" ] || fail "there is no ready-made program for $(uname -s) $(uname -m). Build it instead (needs Rust and a C compiler):
  cargo install --locked --git $REPO europenny-cli"

    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    trap 'exit 1' HUP INT TERM
    fetch SHA256SUMS "$tmp/SHA256SUMS" || fail "could not get SHA256SUMS from $BASE"
    # The one archive for this system, by the name the release gives it.
    line=$(grep -E "^[0-9a-f]{64} [ *]europenny-v[0-9A-Za-z.+-]+-$t\.tar\.gz\$" "$tmp/SHA256SUMS" | head -n 1) || true
    [ -n "$line" ] || fail "the release at $BASE has no archive for $t"
    want=${line%% *}
    file=${line#*europenny-}
    name=europenny-${file%.tar.gz}
    echo "Getting $name.tar.gz"
    fetch "$name.tar.gz" "$tmp/archive.tar.gz" || fail "could not get $name.tar.gz from $BASE"
    [ "$(sha256 "$tmp/archive.tar.gz")" = "$want" ] ||
        fail "$name.tar.gz does not have the checksum SHA256SUMS names; nothing was installed"
    tar -xzf "$tmp/archive.tar.gz" -C "$tmp" "$name/europenny" ||
        fail "$name.tar.gz does not hold the program"

    if [ -n "$dry" ]; then
        echo "Dry run: the checksum is right; would put europenny into $dir. Nothing was installed."
        return 0
    fi
    mkdir -p "$dir"
    # A new file renamed into place, so a running europenny is not written into.
    cp "$tmp/$name/europenny" "$dir/.europenny.new.$$"
    chmod 755 "$dir/.europenny.new.$$"
    mv -f "$dir/.europenny.new.$$" "$dir/europenny"
    echo "Installed $dir/europenny"
    "$dir/europenny" --version || echo "It did not start. This system may be too old for the ready-made program; build it instead:
  cargo install --locked --git $REPO europenny-cli"
    case ":$PATH:" in
        *":$dir:"*) ;;
        *)
            echo "$dir is not on your PATH yet. Add this line to your shell profile (~/.zshrc, ~/.bashrc or ~/.profile) and open a new terminal:"
            echo "  export PATH=\"$dir:\$PATH\""
            ;;
    esac
    echo "Next, with a folder of your choice for your papers:"
    echo "  claude plugin install europenny --marketplace pmb0ss/europenny --config data_dir=\"\$HOME/papers\""
}

# Called at the end, so a download cut off half way runs nothing.
main "$@"
