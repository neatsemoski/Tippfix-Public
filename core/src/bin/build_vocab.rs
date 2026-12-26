//! Baut einmalig data/vocab.tsv: häufige Wörter, die laut Wörterbuch richtig sind,
//! in der richtigen Schreibweise (z. B. "haus" -> "Haus").
//! Aufruf: cargo run --release --bin build_vocab -- <data_dir> <min_count>

use spellbook::Dictionary;
use std::io::Write;
use std::path::Path;

fn load(dir: &Path, name: &str) -> Dictionary {
    let aff = std::fs::read_to_string(dir.join(format!("{name}.aff"))).unwrap();
    let dic = std::fs::read_to_string(dir.join(format!("{name}.dic"))).unwrap();
    Dictionary::new(&aff, &dic).unwrap()
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = Path::new(&args[1]);
    let min: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(3);
    let de = vec![load(dir, "de_DE_frami")];
    let en = vec![load(dir, "en_US"), load(dir, "en_GB")];
    let mut out = std::io::BufWriter::new(std::fs::File::create(dir.join("vocab.tsv")).unwrap());
    for (lang, file, dicts) in [("de", "de_full.txt", &de), ("en", "en_full.txt", &en)] {
        let text = std::fs::read_to_string(dir.join("download").join(file)).unwrap();
        let mut kept = 0;
        for line in text.lines() {
            let Some((w, c)) = line.split_once(' ') else { continue };
            let Ok(c) = c.trim().parse::<u64>() else { continue };
            if c < min {
                break; // Liste ist nach Häufigkeit sortiert
            }
            if w.chars().count() < 1 || !w.chars().all(|ch| ch.is_alphabetic() || ch == '\'') {
                continue;
            }
            let ok = |x: &str| dicts.iter().any(|d| d.check(x));
            let form = if ok(w) {
                w.to_string()
            } else if ok(&cap(w)) {
                cap(w)
            } else {
                continue;
            };
            writeln!(out, "{lang}\t{form}\t{c}").unwrap();
            kept += 1;
        }
        eprintln!("{lang}: {kept} Wörter");
    }
}
