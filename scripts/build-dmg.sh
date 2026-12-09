#!/bin/bash
# Compila Sail in release e crea dist/Sail-<versione>-<arch>.dmg.
# Firma con il certificato "Sail Dev" se c'è (vedi crea-certificato.sh), altrimenti ad-hoc.
set -euo pipefail
cd "$(dirname "$0")/.."
VER=$(python3 -c "import json;print(json.load(open('src-tauri/tauri.conf.json'))['version'])")
ARCH=$(uname -m); [ "$ARCH" = x86_64 ] && ARCH=intel
(cd src-tauri && cargo build --release --features custom-protocol)
B=$(mktemp -d); A="$B/Sail.app/Contents"; trap 'rm -rf "$B"' EXIT
mkdir -p "$A/MacOS" "$A/Resources" dist
cp src-tauri/target/release/sail "$A/MacOS/sail"
cp src-tauri/icons/icon.icns "$A/Resources/icon.icns"
cat > "$A/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleDevelopmentRegion</key><string>it</string>
<key>CFBundleDisplayName</key><string>Sail</string>
<key>CFBundleName</key><string>Sail</string>
<key>CFBundleExecutable</key><string>sail</string>
<key>CFBundleIconFile</key><string>icon</string>
<key>CFBundleIdentifier</key><string>dev.andrea.sail</string>
<key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$VER</string>
<key>CFBundleVersion</key><string>$VER</string>
<key>LSMinimumSystemVersion</key><string>10.15</string>
<key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
if security find-certificate -c "Sail Dev" >/dev/null 2>&1; then ID="Sail Dev"; else ID="-"; echo "Certificato \"Sail Dev\" assente: firma ad-hoc."; fi
codesign --force --deep --sign "$ID" "$B/Sail.app"
ln -s /Applications "$B/Applications"
OUT="dist/Sail-$VER-$ARCH.dmg"; rm -f "$OUT"
hdiutil create -volname Sail -srcfolder "$B" -ov -format UDZO "$OUT" >/dev/null
echo "Creato $OUT (firma: $ID)"
