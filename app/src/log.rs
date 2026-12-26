//! Kleines Protokoll für Start, Ende und Fehler. Es enthält NIE getippten Text.
//!
//! Gespeichert werden nur der Zeitpunkt (UTC), das Ereignis und bei Fehlern die Stelle im Programm
//! (Datei:Zeile). Die Fehlermeldung selbst wird bewusst nicht aufgeschrieben, weil Rust-Meldungen
//! bei Textfehlern Teile des Textes enthalten können.
//!
//! Zweck: Wenn die App einmal ohne Absturzbericht verschwindet, zeigt das Protokoll, ob sie normal
//! beendet wurde (Eintrag „Ende“) oder von außen abgebrochen wurde (nach „Start“ fehlt „Ende“).

use crate::settings::home;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const FILE: &str = "protokoll.txt";
/// Ab dieser Größe wird die ältere Hälfte weggeworfen.
const MAX_BYTES: u64 = 100_000;
/// So viele abgefangene Fehler werden pro Start aufgeschrieben. Danach ein einzelner Hinweis.
const MAX_ERRORS: u32 = 200;

static ERRORS: AtomicU32 = AtomicU32::new(0);

pub fn file() -> PathBuf {
    home().join(FILE)
}

/// Ein Ereignis ins Protokoll schreiben. Darf nie abstürzen oder blockieren: alle Fehler werden ignoriert.
pub fn event(text: &str) {
    event_at(&file(), text);
}

fn event_at(path: &Path, text: &str) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if std::fs::metadata(path).map(|m| m.len() > MAX_BYTES).unwrap_or(false) {
        shorten(path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{} | {}", timestamp(), text);
    }
}

/// Die neuere Hälfte der Zeilen behalten. Arbeitet mit ganzen Zeilen, nie mit Byte-Positionen.
fn shorten(path: &Path) {
    if let Ok(old) = std::fs::read_to_string(path) {
        let lines: Vec<&str> = old.lines().collect();
        let kept = lines[lines.len() / 2..].join("\n");
        let _ = std::fs::write(path, format!("{kept}\n"));
    }
}

/// Zeile für einen abgefangenen Fehler: nur Thread und Stelle im Programm, keine Meldung.
fn panic_line(thread: &str, file: &str, line: u32, column: u32) -> String {
    let name = Path::new(file).file_name().and_then(|n| n.to_str()).unwrap_or("?");
    format!("FEHLER abgefangen | Thread {thread} | {name}:{line}:{column}")
}

/// Ersetzt die Standard-Ausgabe bei Programmfehlern durch einen Protokolleintrag ohne Textinhalt.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let count = ERRORS.fetch_add(1, Ordering::Relaxed);
        if count > MAX_ERRORS {
            return;
        }
        if count == MAX_ERRORS {
            event("weitere Fehler werden in diesem Lauf nicht mehr protokolliert");
            return;
        }
        let thread = std::thread::current().name().unwrap_or("ohne Namen").to_string();
        let line = match info.location() {
            Some(l) => panic_line(&thread, l.file(), l.line(), l.column()),
            None => format!("FEHLER abgefangen | Thread {thread} | Stelle unbekannt"),
        };
        event(&line);
    }));
}

/// "2026-11-16 01:30:12 UTC", ohne Zusatzbibliothek berechnet.
fn timestamp() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format_utc(secs)
}

fn format_utc(secs: u64) -> String {
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Tage seit 1970 in Datum umrechnen (Algorithmus von Howard Hinnant)
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC", rem / 3_600, rem % 3_600 / 60, rem % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tippfix-log-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("protokoll.txt")
    }

    #[test]
    fn utc_time_is_formatted_correctly() {
        assert_eq!(format_utc(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(format_utc(1_700_000_000), "2023-11-14 22:13:20 UTC");
        assert_eq!(format_utc(1_794_792_612), "2026-11-16 01:30:12 UTC");
        assert_eq!(format_utc(951_782_400), "2000-02-29 00:00:00 UTC"); // Schaltjahr
    }

    #[test]
    fn panic_line_contains_only_place_and_thread() {
        let line = panic_line("main", "/Users/jemand/Claude/Auto tastatur/app/src/typing.rs", 214, 24);
        assert_eq!(line, "FEHLER abgefangen | Thread main | typing.rs:214:24");
    }

    #[test]
    fn events_are_appended_with_a_time() {
        let path = temp_file("append");
        event_at(&path, "Start");
        event_at(&path, "Ende: über das Menü beendet");
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with("| Start"), "{}", lines[0]);
        assert!(lines[1].ends_with("| Ende: über das Menü beendet"));
        assert!(lines[0].contains(" UTC | "));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn long_file_is_shortened_by_whole_lines_even_with_umlauts() {
        let path = temp_file("shorten");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let line = "2026-11-16 01:30:12 UTC | Ende: über das Menü beendet, schön und größer\n";
        std::fs::write(&path, line.repeat(2_000)).unwrap(); // ca. 150 KB
        event_at(&path, "neu");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.len() < 100_000, "{}", text.len());
        assert!(text.lines().all(|l| l.contains(" UTC | ")), "jede Zeile ist noch ganz");
        assert!(text.trim_end().ends_with("| neu"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
