#!/bin/zsh
# Baut Tippfix.app und richtet den Datenordner ein. Lädt nichts aus dem Internet.
set -e
ROOT="${0:A:h:h}"
HOME_DIR="$HOME/Library/Application Support/Tippfix"
APP="$HOME/Applications/Tippfix.app"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/app/Cargo.toml" | head -n 1)"
export PATH="$HOME/.cargo/bin:$PATH"

echo "1/4 App bauen"
(cd "$ROOT/app" && cargo build --release)

echo "2/4 Datenordner einrichten: $HOME_DIR"
mkdir -p "$HOME_DIR/data" "$HOME_DIR/models"
chmod 700 "$HOME_DIR"
for f in de_DE_frami.aff de_DE_frami.dic en_US.aff en_US.dic en_GB.aff en_GB.dic vocab.tsv; do
  cp "$ROOT/data/$f" "$HOME_DIR/data/$f"
done
# KI-Programm und Modell: Verknüpfung statt Kopie (spart 7 GB)
ln -sfn "$ROOT/vendor/llama.cpp/llama-b12374" "$HOME_DIR/llama"
for m in "$ROOT"/models/*.gguf(N); do ln -sf "$m" "$HOME_DIR/models/${m:t}"; done
# Links, deren Modell im Projekt nicht mehr liegt, entfernen (nur die Links, nie die Modelldateien).
# Ein toter Link hatte am 22.11.2026 die KI lahmgelegt.
for l in "$HOME_DIR"/models/*.gguf(N); do
  if [[ -L "$l" && ! -e "$l" ]]; then rm -f "$l"; echo "   toter Link entfernt: ${l:t}"; fi
done

echo "3/4 App-Paket bauen: $APP"
mkdir -p "$APP/Contents/MacOS"
cp "$ROOT/app/target/release/tippfix" "$APP/Contents/MacOS/Tippfix"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>local.tippfix.app</string>
  <key>CFBundleName</key><string>Tippfix</string>
  <key>CFBundleExecutable</key><string>Tippfix</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSUIElement</key><true/>
  <key>NSHumanReadableCopyright</key><string>Nur für den eigenen Gebrauch.</string>
</dict>
</plist>
PLIST

echo "4/4 Signieren"
# Developer ID bevorzugen (damit Hardened Runtime + Bedienungshilfen-Freigabe bei Updates stabil bleiben),
# sonst lokales Zertifikat "Tippfix lokal" oder Ad-hoc.
DEV_ID="$(security find-identity -v -p codesigning | sed -n 's/.*"\(Developer ID Application: [^"]*\)".*/\1/p' | head -n 1)"
if [[ -n "$DEV_ID" ]]; then
  codesign --force --deep --options runtime --timestamp --sign "$DEV_ID" --identifier local.tippfix.app "$APP"
elif security find-certificate -c "Tippfix lokal" >/dev/null 2>&1; then
  codesign --force --deep --sign "Tippfix lokal" --identifier local.tippfix.app "$APP"
else
  codesign --force --deep --sign - --identifier local.tippfix.app "$APP"
fi
echo "Fertig: $APP"
