# Tippfix

Lokale Rechtschreib- und Satzkorrektur-App in Rust für **macOS** und **Windows 11** mit lokalem `llama-server` (`127.0.0.1:9931`, `--offline`, geschützt per lokalem `llm.key`). Kein Cloud-Versand, keine Telemetrie.

## Features

- **Sofort-Korrektur** beim Tippen über lokale Hunspell-Wörterbücher (`de_DE_frami`, `en_US`, `en_GB`) und gewichtete Tippfehler-Distanz (QWERTZ-Nachbartasten, Umlaut-Patzer, Transpositionen).
- **Lokale Satzkorrektur** über `llama-server` (u. a. Getrennt-/Zusammenschreibung, Tippfehler in deutschen Substantiven mitten im Satz, Groß-/Kleinschreibung, Satzzeichen) mit strenger Plausibilitätsprüfung gegen Sinnentstellungen.
- **Passwortschutz & Ausnahmen:** Passwortfelder, Terminals, Code-Editoren und Passwort-Manager werden ausgespart.
- **Rückgängig & Lernen:** `⌘Z` (macOS) bzw. `Strg+Z` (Windows) nimmt die letzte Korrektur zurück und merkt sich das Wort.
- **Transparenz:** Das geladene `.gguf`-Modell wird beim Start in `protokoll.txt` protokolliert (`KI gestartet (<dateiname>.gguf)`). Es wird kein getippter Text gespeichert.

## Projektstruktur

- `core/` – Korrektur-Engine (`tippfix-core`): Wörterbuch-Check, Tippfehler-Gewichtung, Satzkorrektur-Validierung und lokale LLM-Anbindung.
- `app/` – Desktop-App (`tippfix`): Menüleisten-/Tray-App, Tastatur-Hook, KI-Hintergrund-Thread (`ai_worker` 50 ms / Idle-Wait 450 ms), `llama-server`-Verwaltung und Logging.
- `data/` – Hunspell-Wörterbücher (`de_DE_frami`, `en_US`, `en_GB`) und `vocab.tsv`.
- `scripts/` – Build-, Installations- und Paket-Skripte für macOS und Windows 11.

*(Lokale `.gguf`-Modelle und `llama.cpp`-Binaries sind nicht Teil dieses Repositories.)*

## Wichtige Voraussetzung: System-Schreibhilfen deaktivieren

Damit sich Betriebssystem und Tippfix beim Tippen nicht gegenseitig überschreiben, sollten die eingebauten Autokorrekturen deaktiviert sein:

- **macOS:** Systemeinstellungen → Tastatur → Texteingabe → *Bearbeiten…* → **Rechtschreibung automatisch korrigieren** ausschalten (empfohlen auch: automatische Großschreibung und Punkt nach doppeltem Leerzeichen deaktivieren).
- **Windows 11:** Einstellungen → Zeit und Sprache → Eingabe → **Falsch geschriebene Wörter automatisch korrigieren** und **Falsch geschriebene Wörter hervorheben** ausschalten.

## Build & Installation

### macOS (Apple Silicon – fertiger Installer)
1. **`Tippfix-0.1.1-arm64.pkg`** unter [GitHub Releases](https://github.com/neatsemoski/Tippfix-Public/releases) herunterladen und installieren (Developer-ID-signiert & von Apple notarisiert, macOS 13+ Apple Silicon).
   - Enthält `Tippfix.app` (`/Applications/Tippfix.app`), Hunspell-Wörterbücher und `llama-server` (`arm64`).
2. Ein passendes **`.gguf`-Sprachmodell** herunterladen und in `~/Library/Application Support/Tippfix/models/` ablegen (der Ordner wird beim ersten Start automatisch erstellt).
   - Ohne Modell läuft die sofortige Wörterbuch-Korrektur bereits out of the box; mit Modell kommt die lokale KI-Satzkorrektur dazu.
3. Beim ersten Start **Bedienungshilfen** für Tippfix freigeben (*Systemeinstellungen → Datenschutz & Sicherheit → Bedienungshilfen*) und macOS-Autokorrektur deaktivieren (siehe oben).

### macOS (selbst bauen)
```bash
# Tests
cargo test --manifest-path core/Cargo.toml --all-targets
cargo test --manifest-path app/Cargo.toml

# Release bauen, ~/Applications/Tippfix.app installieren & lokal signieren
./scripts/build-mac.sh

# Starten
open ~/Applications/Tippfix.app
```

- **Datenordner:** `~/Library/Application Support/Tippfix/` (`data/`, `models/`, `llama`, `llm.key`, `protokoll.txt`, `eigene-woerter.txt`).
- **Debug-Logs:** `TIPPFIX_DEBUG=1` aktiviert `[tippfix-ai]`-Ausgaben in `core/src/lib.rs`.
- **Voraussetzungen:** Lokale `llama.cpp`-Binaries unter `vendor/llama.cpp/` und mindestens ein `.gguf`-Modell unter `models/`.

### Windows 11
Siehe [scripts/README-WINDOWS.md](scripts/README-WINDOWS.md) für die vollständige Anleitung (`scripts\install-win.ps1`, `scripts\setup-win-llama.ps1`, `scripts\build-win.ps1`).

- **Datenordner:** `%APPDATA%\Tippfix\` (`protokoll.txt`, `models\`, `llama\`).

## KI-Modellwahl (wichtig für Windows-Clients)

`pick_model` in `app/src/llm_server.rs` sortiert alle `.gguf`-Dateien im `models`-Ordner (außer `mmproj`) nach Dateigröße:
- **≥ 24 GB RAM:** größtes Modell
- **< 24 GB RAM:** kleinstes Modell

> **Hinweis:** Es wird nur der gesamte System-RAM geprüft, nicht der GPU-VRAM. Auf Arbeits-/Windows-Clients sollte ein **kleineres Modell** eingesetzt werden – liegt zusätzlich ein großes Modell im Ordner `models\`, wählt Tippfix bei ≥ 24 GB RAM automatisch das große (was dort deutlich langsamer sein kann). Großes Modell daher entfernen oder umbenennen (z. B. `.gguf.off`).

Aktives Modell unter Windows anzeigen:
```powershell
Get-CimInstance Win32_Process -Filter "Name='llama-server.exe'" | Select-Object ProcessId, CommandLine
```

## Lizenz & Drittanbieter

- Der Tippfix-Quellcode steht unter der [MIT-Lizenz](LICENSE).
- Die Wörterbuchdaten unter `data/` stammen aus den jeweiligen Open-Source-Hunspell-Wörterbüchern (`de_DE_frami`, `en_US`, `en_GB`) und unterliegen deren jeweiligen Lizenzen.
