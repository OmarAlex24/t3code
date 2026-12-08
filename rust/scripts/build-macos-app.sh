#!/usr/bin/env bash
# Builds `T3 Code.app`: the native desktop app (t3-ui-rune) with t3-server and the t3 CLI beside it
# in Contents/MacOS. Double-clicking it joins the server already running for ~/.t3-rune (or
# $T3CODE_HOME), else starts one as a child it stops on quit; no terminal, flags or pairing.
#
# Usage: rust/scripts/build-macos-app.sh [--out <dir>] [--target <triple>] [--no-sign]
#   --out      where T3 Code.app goes (default: rust/target/macos)
#   --target   a Rust target triple, e.g. aarch64-apple-darwin (default: the host)
#   --no-sign  skip the ad-hoc code signature
set -euo pipefail

usage() {
  sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'
}

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
RUST_DIR="$ROOT/rust"
OUT="$RUST_DIR/target/macos"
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
  BIN_DIR="$RUST_DIR/target/$TARGET/release"
else
  BIN_DIR="$RUST_DIR/target/release"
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
# user's login shell puts them, so the launcher takes that PATH before starting the app.
cat >"$CONTENTS/MacOS/T3 Code" <<'LAUNCHER'
#!/bin/sh
here="$(cd "$(dirname "$0")" && pwd)"
login_path="$("${SHELL:-/bin/zsh}" -ilc 'printf "__T3_PATH__%s__T3_PATH__" "$PATH"' 2>/dev/null |
  sed -n 's/.*__T3_PATH__\(.*\)__T3_PATH__.*/\1/p')"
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
ICON_PNG="$ROOT/assets/nightly/nightly-macos-1024.png"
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
  rm -rf "$ICONSET_DIR"
  ICON_ENTRY="  <key>CFBundleIconFile</key>
  <string>T3Code</string>"
else
  echo "note: no icon (needs sips and iconutil, and $ICON_PNG)" >&2
fi

VERSION="$(git -C "$ROOT" describe --tags --always 2>/dev/null || echo 0.0.0)"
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
  <string>${VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${VERSION}</string>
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
  # Ad hoc, so Apple silicon runs it; distribute with a Developer ID signature instead.
  codesign --force --deep --sign - "$APP"
fi

echo
echo "Built: $APP"
echo "Open it:    open \"$APP\""
echo "Or install: cp -R \"$APP\" /Applications/"
