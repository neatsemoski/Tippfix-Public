# Tippfix auf Windows 11

**Stand:** Der Windows-Code ist geschrieben und besteht auf dem Mac die **Typprüfung für Windows** (`cargo check --target x86_64-pc-windows-msvc`), ohne Fehler und ohne Warnungen. Er wurde aber **noch nie auf Windows gebaut, gelinkt oder ausprobiert**. Ob Hook, Senden von Tasten und Passwortschutz im Alltag funktionieren, zeigt erst der Test auf dem PC (Abschnitt 7).

Alles läuft lokal. Das KI-Programm hört nur auf `127.0.0.1`, die App öffnet sonst keine Verbindung.

> **Wichtige Voraussetzung:** Systemeigene Schreibhilfen deaktivieren, damit sich Windows und Tippfix nicht gegenseitig überschreiben:  
> **Einstellungen → Zeit und Sprache → Eingabe → „Falsch geschriebene Wörter automatisch korrigieren“ und „Falsch geschriebene Wörter hervorheben“ ausschalten.**

## 1. Was auf dem Windows-PC installiert werden muss (mit deinem OK)

| Programm | Wozu | Größe |
|---|---|---|
| **Visual Studio Build Tools** (Arbeitslast „Desktopentwicklung mit C++“) | der Linker von Microsoft, ohne den Rust unter Windows nicht baut | ca. 6 GB |
| **Rust** (`rustup-init.exe` von rustup.rs, Standard-Einstellungen) | Programmiersprache | ca. 1,5 GB |

Beide kommen von den offiziellen Seiten. Mehr braucht der Bau nicht.

**Abkürzung:** `.\scripts\install-win.ps1` erledigt alles in einem Zug: Build Tools (Microsoft-Signatur geprüft), Rust (SHA-256 geprüft), Bauen, KI-Programm (SHA-256 von GitHub geprüft) und das kleine KI-Modell direkt von Google auf Hugging Face (SHA-256 geprüft). Vorhandenes wird übersprungen, vor jedem Download wird gefragt. Am Ende startet Tippfix, außer das Fenster läuft als Administrator. Die Abschnitte unten beschreiben die Einzelschritte.

**Passwortschutz im Zweifel:** Kann Windows nicht sagen, ob das Feld ein Passwortfeld ist, korrigiert Tippfix dort nicht. Startet die Erkennung gar nicht, korrigiert Tippfix nirgends, und das Menü zeigt „Passwortschutz AUS, darum korrigiert Tippfix nichts“. Auf Webseiten mit einem Passwortfeld lässt Tippfix oft die ganze Seite in Ruhe.

## 2. Projekt auf den PC bringen

Auf dem Mac `scripts/pack-for-windows.sh` ausführen. Es entsteht `Tippfix-fuer-Windows.zip` (ohne Mac-Programme, mit dem kleinen KI-Modell). Per USB-Stick oder Netzwerkordner auf den PC kopieren und entpacken.

## 3. KI-Programm holen

In PowerShell im entpackten Ordner:

```powershell
.\scripts\setup-win-llama.ps1
```

Das Skript zeigt Version, Quelle und Größe, fragt nach, lädt von der offiziellen GitHub-Seite, **prüft die SHA-256-Prüfsumme** und installiert nach `%APPDATA%\Tippfix\llama`. Es nimmt die Vulkan-Version (passt zu AMD-Grafik). Macht Vulkan Probleme: `-Variant cpu`.

## 4. Bauen und installieren

```powershell
.\scripts\build-win.ps1
```

Das Skript baut die App, richtet `%APPDATA%\Tippfix` ein (Wörterbücher, Modelle) und kopiert `Tippfix.exe` nach `%LOCALAPPDATA%\Programs\Tippfix`. Autostart gibt es nur mit `-Autostart`. Löschst du die Verknüpfung `Tippfix.lnk` im Startordner, ist er wieder aus.

Beim ersten Start meldet **SmartScreen** „Der Computer wurde durch Windows geschützt“, weil die Datei selbst gebaut und nicht signiert ist. „Weitere Informationen“ → „Trotzdem ausführen“.

## 5. Welches KI-Modell?

Die App nimmt bei **24 GB Arbeitsspeicher oder mehr das größte Modell**, sonst das kleinste. Dein PC hat 32 GB, würde also das 12B-Modell (7 GB) nehmen. Bei einer schwachen Grafikkarte kann das langsam sein (Sekunden pro Antwort). Deshalb liegt zum Start nur das kleine Modell (3,3 GB) im Paket. Ist es schnell genug, aber zu ungenau, kommt das große später dazu (`--all-models`).

## 6. Bedienung unter Windows

| | Mac | Windows |
|---|---|---|
| Korrektur zurücknehmen | ⌘Z | **Strg+Z** |
| Umformulieren | ⌥⌘J | **Strg + linke Alt-Taste + J** |
| Vorschlag übernehmen | ⌥1 bis ⌥3 | **linke Alt-Taste + 1 bis 3** |

Die rechte Alt-Taste (AltGr) bleibt für `@`, `€` und `{` frei. Der Status steht im Symbol rechts unten in der Taskleiste (Tooltip und Menü). **Wichtig: dort muss „Passwortschutz an“ stehen.**

**Protokoll:** Das Menü „Protokoll anzeigen …“ öffnet `%APPDATA%\Tippfix\protokoll.txt`. Dort stehen Start, Ende (nur bei normalem Beenden) und abgefangene Fehler mit Datei und Zeile, **nie getippter Text**. Fehlt nach einem „Start“ das „Ende“, wurde die App von außen beendet oder ist abgestürzt.

## 7. Was wir auf dem PC zusammen prüfen

- Baut es ohne Fehler?
- „Danke fr dich “ in Notepad → wird zu „für“?
- **Passwortschutz:** In einem Passwortfeld (Browser und Windows-Anmeldedialog) darf nichts korrigiert werden.
- Strg+Z nimmt die Korrektur zurück, und das Wort wird gemerkt.
- `@` und `€` per AltGr tippen sich normal.
- Ein Programm mit Administratorrechten: dort greift Tippfix nicht ein (Windows verbietet es), das ist gewollt.

## 8. Bekannte Grenzen

- **Passwortfelder:** Die Erkennung nutzt „UI Automation“. Sie ist so gut wie das jeweilige Programm sie unterstützt. Das Statusmenü zeigt, ob sie läuft. Zusätzlich sind Terminals, Code-Editoren, Passwort-Manager und Fernsteuerung ausgenommen (Menü „Aktuelle App ausnehmen“).
- **Tottasten** (`^`, `´`, `` ` ``): Das Wort, in dem eine vorkommt, wird nicht korrigiert, weil sich das Zeichen erst im Programm zusammensetzt.
- **Sehr schnelles Tippen:** Tippst du schneller, als die Korrektur ankommt, kann ein Wort ausnahmsweise falsch ersetzt werden. Strg+Z hilft.
- Einige Spiele und ältere Programme ignorieren Unicode-Eingaben. Dort bitte ausnehmen.

## 9. Deinstallieren

`%LOCALAPPDATA%\Programs\Tippfix`, `%APPDATA%\Tippfix` und die Verknüpfung `Tippfix.lnk` im Startordner löschen. Sonst wurde nichts verändert.
