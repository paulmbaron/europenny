#!/bin/sh
# Installs europenny for the current user on Linux or macOS. No root needed.
#   curl -fsSL https://raw.githubusercontent.com/paulmbaron/europenny/main/install.sh | sh
# Downloads the archive of the latest release, checks it against SHA256SUMS and
# puts the program into ~/.local/bin. It edits no shell profile.
#   --dry-run              download and check, install nothing
#   EUROPENNY_INSTALL_DIR  another folder for the program
#   EUROPENNY_BASE_URL     where the release files are: a URL or a local folder
set -eu

REPO=https://github.com/paulmbaron/europenny

fail() {
    echo "europenny install: $*" >&2
    exit 1
}

BUILD="Build it instead (needs Rust and a C compiler):
  cargo install --locked --git $REPO europenny-cli"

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

cleanup() {
    [ -z "$tmp" ] || rm -rf "$tmp"
    [ -z "$new" ] || rm -f "$new"
}

main() {
    dry=
    tmp=
    new=
    for a in "$@"; do
        case "$a" in
            --dry-run) dry=1 ;;
            *) fail "unknown argument $a (known: --dry-run)" ;;
        esac
    done
    BASE=${EUROPENNY_BASE_URL:-$REPO/releases/latest/download}
    dir=${EUROPENNY_INSTALL_DIR:-$HOME/.local/bin}
    t=$(target)
    [ -n "$t" ] || fail "there is no ready-made program for $(uname -s) $(uname -m). $BUILD"
    command -v sha256sum >/dev/null 2>&1 || command -v shasum >/dev/null 2>&1 ||
        fail "neither sha256sum nor shasum is on this system, so a download cannot be checked; nothing was installed. $BUILD"

    trap cleanup EXIT
    trap 'exit 1' HUP INT TERM
    tmp=$(mktemp -d)
    fetch SHA256SUMS "$tmp/SHA256SUMS" || fail "could not get SHA256SUMS from $BASE; there may be no release yet. $BUILD"
    # The one archive for this system, by the name the release gives it.
    line=$(grep -E "^[0-9a-f]{64} [ *]europenny-v[0-9A-Za-z.+-]+-$t\.tar\.gz\$" "$tmp/SHA256SUMS" | head -n 1) || true
    [ -n "$line" ] || fail "the release at $BASE has no archive for $t. $BUILD"
    want=${line%% *}
    file=${line#*europenny-}
    name=europenny-${file%.tar.gz}
    echo "Getting $name.tar.gz"
    fetch "$name.tar.gz" "$tmp/archive.tar.gz" || fail "could not get $name.tar.gz from $BASE. $BUILD"
    [ "$(sha256 "$tmp/archive.tar.gz")" = "$want" ] ||
        fail "$name.tar.gz does not have the checksum SHA256SUMS names; nothing was installed"
    tar -xzf "$tmp/archive.tar.gz" -C "$tmp" "$name/europenny" ||
        fail "$name.tar.gz does not hold the program"

    if [ -n "$dry" ]; then
        echo "Dry run: the checksum is right; would put europenny into $dir. Nothing was installed."
        return 0
    fi
    mkdir -p "$dir"
    # Started once beside its place, then renamed into it: a program that does
    # not run replaces nothing, and a running europenny is not written into.
    new="$dir/.europenny.new.$$"
    cp "$tmp/$name/europenny" "$new"
    chmod 755 "$new"
    version=$("$new" --version) ||
        fail "the program does not start here; what was installed before is unchanged. This system may be too old for it. $BUILD"
    mv -f "$new" "$dir/europenny"
    new=
    echo "Installed $dir/europenny"
    echo "$version"
    case ":$PATH:" in
        *":$dir:"*) ;;
        *)
            echo "$dir is not on your PATH yet. Add this line to your shell profile (~/.zshrc, ~/.bashrc or ~/.profile) and open a new terminal:"
            echo "  export PATH=\"$dir:\$PATH\""
            ;;
    esac
    echo "Next, with a folder of your choice for your papers:"
    echo "  claude plugin install europenny --marketplace paulmbaron/europenny --config data_dir=\"\$HOME/papers\""
}

# Called at the end, so a download cut off half way runs nothing.
main "$@"
