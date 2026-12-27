#!/bin/zsh
# Packt das Projekt für den Windows-Rechner in eine Zip-Datei (ohne Bauordner, ohne Mac-Programme, ohne Testdaten).
# Aufruf:  scripts/pack-for-windows.sh [Zielordner]            nur kleines KI-Modell (ca. 3,3 GB)
#          scripts/pack-for-windows.sh [Zielordner] --all-models   beide Modelle (ca. 10 GB)
#          scripts/pack-for-windows.sh [Zielordner] --ohne-modell  gar kein Modell (nur wenige MB)
set -e
ROOT="${0:A:h:h}"
OUT="${1:-$HOME/Desktop}"
STAGE="$(mktemp -d)/Tippfix"
mkdir -p "$STAGE/models"

rsync -a \
  --exclude '.git' --exclude 'dist' --exclude 'target' --exclude '.DS_Store' \
  --exclude 'vendor' --exclude 'models' \
  --exclude 'data/download' --exclude 'data/eval' --exclude 'docs' \
  "$ROOT/" "$STAGE/"

if [[ "${2:-}" == "--ohne-modell" ]]; then
  : # nur Programm und Wörterbücher, das KI-Modell kommt später (models/ bleibt leer)
elif [[ "${2:-}" == "--all-models" ]]; then
  cp "$ROOT"/models/*.gguf "$STAGE/models/"
else
  # kleinstes Modell zuerst: auf dem Windows-Rechner erst messen, ob das große nötig ist
  SMALL="$(ls -S "$ROOT"/models/*.gguf | tail -1)"
  cp "$SMALL" "$STAGE/models/"
fi

(cd "$(dirname "$STAGE")" && zip -qr "$OUT/Tippfix-fuer-Windows.zip" Tippfix)
rm -rf "$(dirname "$STAGE")"
ls -lh "$OUT/Tippfix-fuer-Windows.zip"
