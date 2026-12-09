#!/bin/sh
# Pubblica una nuova versione: aggiorna il numero di versione, crea il commit e il tag
# e lo invia a GitHub. Il workflow "Release" compila e pubblica la Release con gli aggiornamenti.
# Uso: scripts/release.sh 0.2.0
set -e
V="$1"
[ -n "$V" ] || { echo "Uso: $0 <versione, es. 0.2.0>"; exit 1; }
cd "$(dirname "$0")/.."
sed -i '' -E "s/\"version\": \"[0-9.]+\"/\"version\": \"$V\"/" src-tauri/tauri.conf.json
sed -i '' -E "1,/^version = /s/^version = \"[0-9.]+\"/version = \"$V\"/" src-tauri/Cargo.toml
(cd src-tauri && cargo update -p sail --offline >/dev/null 2>&1 || cargo generate-lockfile >/dev/null)
git add src-tauri/tauri.conf.json src-tauri/Cargo.toml src-tauri/Cargo.lock
git commit -m "Versione $V"
git tag "v$V"
git push origin HEAD "v$V"
echo "Tag v$V inviato: segui la compilazione in GitHub → Actions → Release."
