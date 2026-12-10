#!/usr/bin/env bash
# Builds agentCranny.app (floating Start/Stop panel with the Agent Cranny icon) into the repo root.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"; ROOT="$(dirname "$HERE")"
APP="$ROOT/agentCranny.app"; TMP="$(mktemp -d)"
printf 'let repoRoot = %s\n' "\"$ROOT\"" > "$TMP/Root.swift"
rm -rf "$APP"; mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
swiftc -O "$HERE/main.swift" "$TMP/Root.swift" -o "$APP/Contents/MacOS/agentCranny"
# App icon: render the mark once at 1024px, then scale into an .iconset.
"$APP/Contents/MacOS/agentCranny" --render-icon "$TMP/icon.png"
mkdir "$TMP/AppIcon.iconset"
for s in 16 32 128 256 512; do
  sips -z $s $s "$TMP/icon.png" --out "$TMP/AppIcon.iconset/icon_${s}x${s}.png" >/dev/null
  sips -z $((s*2)) $((s*2)) "$TMP/icon.png" --out "$TMP/AppIcon.iconset/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$TMP/AppIcon.iconset" -o "$APP/Contents/Resources/AppIcon.icns"
# Bundle the dashboard's fonts (Cormorant Garamond, Lora) when the frontend deps are installed;
# without them the switch falls back to the system serif.
FS="$ROOT/frontend/node_modules/@fontsource"
mkdir -p "$APP/Contents/Resources/Fonts"
for f in cormorant-garamond/files/cormorant-garamond-latin-400-normal.woff2 \
         cormorant-garamond/files/cormorant-garamond-latin-400-italic.woff2 \
         lora/files/lora-latin-400-normal.woff2; do
  [ -f "$FS/$f" ] && cp "$FS/$f" "$APP/Contents/Resources/Fonts/"
done
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>agentCranny</string>
<key>CFBundleIconFile</key><string>AppIcon</string>
<key>CFBundleIdentifier</key><string>local.agentcranny.launcher</string>
<key>CFBundleName</key><string>Agent Cranny</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSUIElement</key><true/>
</dict></plist>
PLIST
rm -rf "$TMP"; echo "built $APP"
