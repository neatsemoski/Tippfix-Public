#!/bin/zsh
# Baut ein signiertes, notarisiertes und gestapeltes macOS-Installer-Paket (.pkg)
# für Apple Silicon (arm64) inkl. Wörterbüchern und llama-server (ohne .gguf-Modell).
#
# Optionale Umgebungsvariablen:
#   APP_IDENTITY        z. B. "Developer ID Application: ..." (sonst automatisch aus Schlüsselbund)
#   INSTALLER_IDENTITY  z. B. "Developer ID Installer: ..."   (sonst automatisch aus Schlüsselbund)
#   NOTARY_PROFILE      Keychain-Profil für xcrun notarytool  (Standard: "Tippfix-Notary")
#   VERSION             Paket-Version                         (Standard: aus app/Cargo.toml)
set -euo pipefail

ROOT="${0:A:h:h}"
export PATH="$HOME/.cargo/bin:$PATH"

VERSION="${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/app/Cargo.toml" | head -n 1)}"
NOTARY_PROFILE="${NOTARY_PROFILE:-Tippfix-Notary}"
APP_IDENTITY="${APP_IDENTITY:-$(security find-identity -v -p codesigning | sed -n 's/.*"\(Developer ID Application: [^"]*\)".*/\1/p' | head -n 1)}"
INSTALLER_IDENTITY="${INSTALLER_IDENTITY:-$(security find-identity -v -p basic | sed -n 's/.*"\(Developer ID Installer: [^"]*\)".*/\1/p' | head -n 1)}"

if [[ -z "$APP_IDENTITY" ]]; then
  echo "Fehler: Kein 'Developer ID Application'-Zertifikat im Schlüsselbund gefunden." >&2
  exit 1
fi
if [[ -z "$INSTALLER_IDENTITY" ]]; then
  echo "Fehler: Kein 'Developer ID Installer'-Zertifikat im Schlüsselbund gefunden." >&2
  exit 1
fi

LLAMA_SRC="$ROOT/vendor/llama.cpp/llama-b12374"
if [[ ! -x "$LLAMA_SRC/llama-server" ]]; then
  echo "Fehler: llama-server fehlt unter $LLAMA_SRC" >&2
  exit 1
fi

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
APP="$STAGE/payload/Applications/Tippfix.app"
OUT_DIR="$ROOT/dist"
mkdir -p "$OUT_DIR" "$APP/Contents/MacOS" "$APP/Contents/Resources/data" "$APP/Contents/Resources/llama"

echo "1/7 Release-Binary bauen (arm64)"
(cd "$ROOT/app" && cargo build --release)
cp "$ROOT/app/target/release/tippfix" "$APP/Contents/MacOS/Tippfix"

echo "2/7 Wörterbücher und llama-server ins App-Bundle kopieren"
for f in de_DE_frami.aff de_DE_frami.dic en_US.aff en_US.dic en_GB.aff en_GB.dic vocab.tsv; do
  cp "$ROOT/data/$f" "$APP/Contents/Resources/data/$f"
done

# Nur llama-server, seine direkt gelinkten dylibs (+ Symlinks) und LICENSE mitnehmen.
cp -a \
  "$LLAMA_SRC/llama-server" \
  "$LLAMA_SRC/LICENSE" \
  "$LLAMA_SRC"/libllama-server-impl.dylib \
  "$LLAMA_SRC"/libllama-common*.dylib \
  "$LLAMA_SRC"/libmtmd*.dylib \
  "$LLAMA_SRC"/libllama.1*.dylib \
  "$LLAMA_SRC"/libllama.dylib \
  "$LLAMA_SRC"/libggml.1*.dylib \
  "$LLAMA_SRC"/libggml.dylib \
  "$LLAMA_SRC"/libggml-base*.dylib \
  "$LLAMA_SRC"/libggml-blas*.dylib \
  "$LLAMA_SRC"/libggml-cpu*.dylib \
  "$LLAMA_SRC"/libggml-metal*.dylib \
  "$LLAMA_SRC"/libggml-rpc*.dylib \
  "$APP/Contents/Resources/llama/"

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
  <key>NSHumanReadableCopyright</key><string>MIT License</string>
</dict>
</plist>
PLIST

echo "3/7 App-Bundle und llama-server signieren (Hardened Runtime + Timestamp)"
for dylib in "$APP"/Contents/Resources/llama/*.dylib; do
  if [[ -f "$dylib" && ! -L "$dylib" ]]; then
    codesign --force --options runtime --timestamp --sign "$APP_IDENTITY" "$dylib"
  fi
done
codesign --force --options runtime --timestamp --sign "$APP_IDENTITY" "$APP/Contents/Resources/llama/llama-server"
codesign --force --options runtime --timestamp --sign "$APP_IDENTITY" "$APP"
codesign --verify --deep --strict --verbose=1 "$APP"

echo "4/7 Installer-Paket (.pkg) bauen und signieren"
COMP_PKG="$STAGE/Tippfix-component.pkg"
FINAL_PKG="$OUT_DIR/Tippfix-${VERSION}-arm64.pkg"
rm -f "$FINAL_PKG"

pkgbuild \
  --root "$STAGE/payload" \
  --identifier local.tippfix.app \
  --version "$VERSION" \
  --install-location "/" \
  "$COMP_PKG"

productbuild \
  --package "$COMP_PKG" \
  --sign "$INSTALLER_IDENTITY" \
  "$FINAL_PKG"

echo "5/7 Bei Apple notarisieren (Profil: $NOTARY_PROFILE)"
xcrun notarytool submit "$FINAL_PKG" --keychain-profile "$NOTARY_PROFILE" --wait

echo "6/7 Notarisierungs-Ticket stapeln"
xcrun stapler staple "$FINAL_PKG"
xcrun stapler validate "$FINAL_PKG"

echo "7/7 Gatekeeper & Prüfsumme verifizieren"
spctl -a -vvv -t install "$FINAL_PKG"
ls -lh "$FINAL_PKG"
shasum -a 256 "$FINAL_PKG"
