#!/usr/bin/env bash
# Builds `T3 Code.app`: the native desktop app (t3-ui-rune) with t3-server and the t3 CLI beside it
# in Contents/MacOS. Double-clicking it joins the server already running for ~/.t3-rune (or
# $T3CODE_HOME), else starts one as a child it stops on quit; no terminal, flags or pairing.
#
# Usage: rust/scripts/build-macos-app.sh [--out <dir>] [--target <triple>] [--no-sign]
#   --out      where T3 Code.app goes (default: $CARGO_TARGET_DIR/macos, else rust/target/macos)
#   --target   a Rust target triple, e.g. aarch64-apple-darwin (default: the host)
#   --no-sign  skip the ad-hoc code signature
# Runs under the stock macOS /bin/bash 3.2: no associative arrays, mapfile or ${var,,}.
set -euo pipefail
unset CDPATH

usage() {
  sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'
}

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
RUST_DIR="$ROOT/rust"
# Cargo resolves a relative CARGO_TARGET_DIR against the directory it runs in: this one.
TARGET_DIR="${CARGO_TARGET_DIR:-$RUST_DIR/target}"
case "$TARGET_DIR" in
  /*) ;;
  *) TARGET_DIR="$PWD/$TARGET_DIR" ;;
esac
OUT="$TARGET_DIR/macos"
TARGET=""
SIGN=1

while [[ $# -gt 0 ]]; do
  case "$1" in
    --out)
      OUT="${2:?--out needs a directory}"
      shift 2
      ;;
    --target)
      TARGET="${2:?--target needs a triple}"
      shift 2
      ;;
    --no-sign)
      SIGN=0
      shift
      ;;
    -h | --help)
      usage
      exit 0
      ;;
    *)
      echo "unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

if [[ "$(uname -s)" != "Darwin" && -z "$TARGET" ]]; then
  echo "warning: not on macOS; the bundle holds this host's binaries unless --target names a darwin triple" >&2
fi

cargo_args=(build --release --manifest-path "$RUST_DIR/Cargo.toml"
  -p t3-server --bin t3-server
  -p t3-cli --bin t3-cli
  -p t3-ui-rune --bin t3-ui-rune)
if [[ -n "$TARGET" ]]; then
  cargo_args+=(--target "$TARGET")
  BIN_DIR="$TARGET_DIR/$TARGET/release"
else
  BIN_DIR="$TARGET_DIR/release"
fi

echo "==> Building t3-server, t3 and t3-ui-rune (release)"
RUSTC_WRAPPER="${RUSTC_WRAPPER-}" cargo "${cargo_args[@]}"

APP="$OUT/T3 Code.app"
CONTENTS="$APP/Contents"
echo "==> Packaging $APP"
rm -rf "$APP"
mkdir -p "$CONTENTS/MacOS" "$CONTENTS/Resources"
install -m 0755 "$BIN_DIR/t3-ui-rune" "$CONTENTS/MacOS/t3-ui-rune"
install -m 0755 "$BIN_DIR/t3-server" "$CONTENTS/MacOS/t3-server"
install -m 0755 "$BIN_DIR/t3-cli" "$CONTENTS/MacOS/t3"

# Finder starts apps with a bare PATH; the agents' CLIs (claude, codex, node) live where the
# user's login shell puts them, so the launcher takes that PATH before starting the app. The
# shell only execs `env`, which prints the exported, colon-joined PATH whatever the shell (fish
# keeps PATH as a list); stdin is closed so an interactive rc file cannot wait on it.
cat >"$CONTENTS/MacOS/T3 Code" <<'LAUNCHER'
#!/bin/sh
unset CDPATH
here="$(cd "$(dirname "$0")" && pwd)"
login_path="$("${SHELL:-/bin/zsh}" -ilc 'exec /usr/bin/env' </dev/null 2>/dev/null |
  sed -n 's/^PATH=//p' | tail -n 1)"
if [ -n "$login_path" ]; then
  PATH="$login_path:$PATH"
fi
export PATH
exec "$here/t3-ui-rune" "$@"
LAUNCHER
chmod 0755 "$CONTENTS/MacOS/T3 Code"

if [[ -f "$ROOT/apps/web/dist/index.html" ]]; then
  # `t3` serves the web app too when it finds a build in Resources/web.
  cp -R "$ROOT/apps/web/dist" "$CONTENTS/Resources/web"
fi

ICON_ENTRY=""
ICONSET_DIR=""
trap 'if [[ -n "$ICONSET_DIR" ]]; then rm -rf "$ICONSET_DIR"; fi' EXIT
# The Rust edition's icon (rust/assets/generate-rust-icon.py), else Nightly's.
ICON_PNG="$ROOT/rust/assets/rust-macos-1024.png"
if [[ ! -f "$ICON_PNG" ]]; then
  ICON_PNG="$ROOT/assets/nightly/nightly-macos-1024.png"
fi
if [[ -f "$ICON_PNG" ]] && command -v sips >/dev/null && command -v iconutil >/dev/null; then
  ICONSET_DIR="$(mktemp -d)"
  ICONSET="$ICONSET_DIR/T3Code.iconset"
  mkdir -p "$ICONSET"
  for size in 16 32 128 256 512; do
    sips -z "$size" "$size" "$ICON_PNG" --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z "$double" "$double" "$ICON_PNG" --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
  done
  iconutil -c icns "$ICONSET" -o "$CONTENTS/Resources/T3Code.icns"
  ICON_ENTRY="  <key>CFBundleIconFile</key>
  <string>T3Code</string>"
else
  echo "note: no icon (needs sips and iconutil, and $ICON_PNG)" >&2
fi

xml_escape() {
  printf '%s' "$1" | sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g' \
    -e 's/"/\&quot;/g' -e "s/'/\&apos;/g"
}

# Both versions must be numeric: x.y.z from the workspace, and the commit count as the build.
SHORT_VERSION="$(sed -n '/^\[workspace.package\]/,/^\[/s/^version *= *"\([^"]*\)".*/\1/p' \
  "$RUST_DIR/Cargo.toml" | head -n 1)"
SHORT_VERSION="${SHORT_VERSION%%[-+]*}"
case "$SHORT_VERSION" in
  "" | *[!0-9.]*) SHORT_VERSION="0.0.0" ;;
esac
BUILD_VERSION="$(git -C "$ROOT" rev-list --count HEAD 2>/dev/null || true)"
case "$BUILD_VERSION" in
  "" | *[!0-9]*) BUILD_VERSION="1" ;;
esac
SHORT_VERSION="$(xml_escape "$SHORT_VERSION")"
BUILD_VERSION="$(xml_escape "$BUILD_VERSION")"
cat >"$CONTENTS/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key>
  <string>T3 Code</string>
  <key>CFBundleDisplayName</key>
  <string>T3 Code</string>
  <key>CFBundleIdentifier</key>
  <string>codes.t3.rune</string>
  <key>CFBundleExecutable</key>
  <string>T3 Code</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${SHORT_VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${BUILD_VERSION}</string>
${ICON_ENTRY}
  <key>LSMinimumSystemVersion</key>
  <string>12.0</string>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key>
  <true/>
</dict>
</plist>
PLIST

if command -v plutil >/dev/null; then
  plutil -lint "$CONTENTS/Info.plist" >/dev/null
fi
if [[ "$SIGN" == 1 ]] && command -v codesign >/dev/null; then
  # Ad hoc, so Apple silicon runs it; distribute with a Developer ID signature instead. Inside
  # out: each Mach-O first, then the bundle (`--deep` is deprecated and signs nothing nested here).
  for binary in t3-server t3 t3-ui-rune; do
    codesign --force --sign - "$CONTENTS/MacOS/$binary"
  done
  codesign --force --sign - "$APP"
  codesign --verify --strict "$APP"
fi

echo
echo "Built: $APP"
echo "Open it:    open \"$APP\""
echo "Or install: cp -R \"$APP\" /Applications/"
