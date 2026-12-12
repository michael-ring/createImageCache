#!/usr/bin/env bash
# Builds release binaries for all supported targets into dist/.
# macOS targets use plain cargo; Linux and Windows use cargo-zigbuild so that
# C dependencies cross-compile without Docker. See AGENTS.md, "Tools and environment".
set -euo pipefail

cd "$(dirname "$0")"

# rustup is keg-only under Homebrew; its toolchain can add targets, brew's rust cannot.
if [ -d /opt/homebrew/opt/rustup/bin ]; then
    export PATH="/opt/homebrew/opt/rustup/bin:$PATH"
fi

BIN_NAME="createImageCache"
DIST_DIR="dist"

# target:builder
TARGETS=(
    "aarch64-apple-darwin:cargo"
    "x86_64-apple-darwin:cargo"
    "x86_64-unknown-linux-gnu:zigbuild"
    "x86_64-pc-windows-gnu:zigbuild"
)

fail() {
    echo "error: $*" >&2
    exit 1
}

command -v cargo >/dev/null || fail "cargo not found; install rustup (brew install rustup)"
command -v rustup >/dev/null || fail "rustup not found; install it (brew install rustup)"

needs_zig=false
for entry in "${TARGETS[@]}"; do
    [ "${entry#*:}" = "zigbuild" ] && needs_zig=true
done
if $needs_zig; then
    command -v zig >/dev/null || fail "zig not found; install it (brew install zig)"
    cargo zigbuild --help >/dev/null 2>&1 || fail "cargo-zigbuild not found; install it (cargo install cargo-zigbuild)"
fi

installed="$(rustup target list --installed)"
for entry in "${TARGETS[@]}"; do
    target="${entry%%:*}"
    grep -qx "$target" <<<"$installed" || fail "rust target missing; run: rustup target add $target"
done

rm -rf "$DIST_DIR"
mkdir -p "$DIST_DIR"

for entry in "${TARGETS[@]}"; do
    target="${entry%%:*}"
    builder="${entry#*:}"
    echo "==> $target ($builder)"

    if [ "$builder" = "zigbuild" ]; then
        cargo zigbuild --release --locked --target "$target"
    else
        cargo build --release --locked --target "$target"
    fi

    ext=""
    case "$target" in *windows*) ext=".exe" ;; esac
    src="target/$target/release/$BIN_NAME$ext"
    [ -f "$src" ] || fail "expected binary not found: $src"
    cp "$src" "$DIST_DIR/$BIN_NAME-$target$ext"
done

# Releases are public: ship the placeholder sample, never the local configuration.
CONFIG_FILE="createImageCache.json.sample"
[ -f "$CONFIG_FILE" ] || fail "$CONFIG_FILE not found next to build-all.sh"
cp "$CONFIG_FILE" "$DIST_DIR/$CONFIG_FILE"

# Redistributing the binaries also redistributes its libraries; License.md lists
# their licenses and the notices that go with them.
LICENSE_FILE="License.md"
[ -f "$LICENSE_FILE" ] || fail "$LICENSE_FILE not found next to build-all.sh"
cp "$LICENSE_FILE" "$DIST_DIR/$LICENSE_FILE"

echo
echo "Built into $DIST_DIR/:"
ls -l "$DIST_DIR"
