//! Misst, wie gut der Kern Tippfehler korrigiert und dass er richtige Wörter in Ruhe lässt.
//! Aufruf: cargo run --release --bin eval -- <data_dir>

use std::path::Path;
use std::time::Instant;
use tippfix_core::{keyboard, Engine, Lang, Verdict};

/// Einfacher Zufallsgenerator (keine Fremd-Bibliothek nötig).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Ein typischer Tippfehler.
fn add_typo(w: &[char], rng: &mut Rng) -> Vec<char> {
    let mut v = w.to_vec();
    let n = v.len();
    let r = rng.below(100);
    let i = rng.below(n);
    if r < 35 {
        // Nachbartaste
        let nb = keyboard::neighbor_keys(v[i]);
        if !nb.is_empty() {
            v[i] = nb[rng.below(nb.len())];
        }
    } else if r < 55 && n >= 2 {
        // vertauscht
        let i = rng.below(n - 1);
        v.swap(i, i + 1);
    } else if r < 75 && n >= 3 {
        // Buchstabe vergessen
        v.remove(i);
    } else if r < 90 {
        // Nachbartaste zusätzlich gedrückt
        let nb = keyboard::neighbor_keys(v[i]);
        if !nb.is_empty() {
            v.insert(i + rng.below(2), nb[rng.below(nb.len())]);
        }
    } else if r < 95 {
        // doppelt
        v.insert(i, v[i]);
    } else {
        // irgendein falscher Buchstabe
        let abc: Vec<char> = "abcdefghijklmnopqrstuvwxyzäöü".chars().collect();
        v[i] = abc[rng.below(abc.len())];
    }
    v
}

#[derive(Default)]
struct Stats {
    n: usize,
    auto_ok: usize,
    auto_wrong: usize,
    sugg_hit: usize,
    sugg_miss: usize,
    said_ok: usize,
    max_ms: f64,
    total_ms: f64,
}

impl Stats {
    fn add(&mut self, v: &Verdict, targets: &[String], ms: f64) {
        self.n += 1;
        self.total_ms += ms;
        self.max_ms = self.max_ms.max(ms);
        match v {
            Verdict::AutoFix(w) if targets.iter().any(|t| t == w) => self.auto_ok += 1,
            Verdict::AutoFix(_) => self.auto_wrong += 1,
            Verdict::Suggest(s) if s.iter().any(|w| targets.iter().any(|t| t == w)) => self.sugg_hit += 1,
            Verdict::Suggest(_) => self.sugg_miss += 1,
            Verdict::Ok => self.said_ok += 1,
        }
    }
    fn print(&self, name: &str) {
        let p = |x: usize| 100.0 * x as f64 / self.n.max(1) as f64;
        let prec = 100.0 * self.auto_ok as f64 / (self.auto_ok + self.auto_wrong).max(1) as f64;
        println!(
            "{name:<28} n={:<5} auto richtig {:5.1}% | auto FALSCH {:4.1}% | Vorschlag dabei {:5.1}% | nicht gelöst {:5.1}% || gelöst gesamt {:5.1}% | Treffsicherheit auto {:5.1}% | Ø {:.2} ms, max {:.1} ms",
            self.n,
            p(self.auto_ok),
            p(self.auto_wrong),
            p(self.sugg_hit),
            p(self.sugg_miss + self.said_ok),
            p(self.auto_ok + self.sugg_hit),
            prec,
            self.total_ms / self.n.max(1) as f64,
            self.max_ms
        );
    }
}

fn timed(engine: &Engine, w: &str, start: bool, lang: Lang) -> (Verdict, f64) {
    let t = Instant::now();
    let v = engine.check_word(w, start, Some(lang));
    (v, t.elapsed().as_secs_f64() * 1000.0)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = Path::new(&args[1]);
    let show = args.iter().any(|a| a == "--show");
    let t = Instant::now();
    let mut engine = Engine::load(dir).expect("laden");
    let env = |k: &str, d: f32| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let mut pr = engine.params;
    pr.hint_max_cost = env("HINT", pr.hint_max_cost);
    pr.name_max_cost = env("NAME", pr.name_max_cost);
    pr.name_min_logfreq = env("NAMEF", pr.name_min_logfreq);
    pr.wide_margin = env("WIDEM", pr.wide_margin);
    pr.auto_margin = env("MARGIN", pr.auto_margin);
    pr.auto_max_cost = env("AUTOMAX", pr.auto_max_cost);
    pr.freq_weight = env("FW", pr.freq_weight);
    pr.lang_bonus = env("LB", pr.lang_bonus);
    engine.params = pr;
    println!("geladen: {} Wörter in {:.1}s", engine.vocab_size(), t.elapsed().as_secs_f32());

    // Wörter nach echter Häufigkeit ziehen (häufige Wörter werden öfter getippt)
    let vocab = std::fs::read_to_string(dir.join("vocab.tsv")).unwrap();
    for lang in ["de", "en"] {
        let words: Vec<(String, f64)> = vocab
            .lines()
            .filter_map(|l| {
                let mut it = l.split('\t');
                let (lg, w, c) = (it.next()?, it.next()?, it.next()?);
                let c: f64 = c.parse().ok()?;
                (lg == lang && w.chars().count() >= 3).then(|| (w.to_string(), c))
            })
            .collect();
        let mut cum = Vec::with_capacity(words.len());
        let mut total = 0.0;
        for (_, c) in &words {
            total += c.sqrt();
            cum.push(total);
        }
        let mut rng = Rng(0x9E3779B97F4A7C15 ^ lang.len() as u64);
        let n_target: usize = std::env::var("N").ok().and_then(|s| s.parse().ok()).unwrap_or(3000);
        for typos in [1, 2] {
            let mut st = Stats::default();
            let mut shown = 0;
            while st.n < n_target {
                // Ziehen mit Gewicht sqrt(Häufigkeit): Mischung aus häufigen und selteneren Wörtern
                let x = (rng.next() % 1_000_000) as f64 / 1_000_000.0 * total;
                let idx = cum.partition_point(|&v| v < x).min(words.len() - 1);
                let pick = &words[idx].0;
                let chars: Vec<char> = pick.chars().collect();
                let mut typo = chars.clone();
                for _ in 0..typos {
                    typo = add_typo(&typo, &mut rng);
                }
                let typo: String = typo.into_iter().collect();
                if typo == *pick || engine.is_valid(&typo, false) {
                    continue; // Tippfehler ergibt echtes Wort: nicht erkennbar, nicht mitzählen
                }
                let lg = if lang == "de" { Lang::De } else { Lang::En };
                let (v, ms) = timed(&engine, &typo, false, lg);
                if show && shown < 25 && matches!(&v, Verdict::AutoFix(w) if w != pick) {
                    println!("   {typo:>16} (soll {pick}) -> {v:?}");
                    shown += 1;
                }
                st.add(&v, std::slice::from_ref(pick), ms);
            }
            st.print(&format!("{lang}: {typos} Tippfehler/Wort"));
        }
    }

    // Echte englische Rechtschreibfehler (Wikipedia-Liste)
    if let Ok(text) = std::fs::read_to_string(dir.join("eval/en_real_typos.txt")) {
        let mut st = Stats::default();
        for line in text.lines() {
            let Some((typo, fix)) = line.split_once("->") else { continue };
            let targets: Vec<String> = fix.split(',').map(|s| s.trim().to_string()).collect();
            if engine.is_valid(typo, false) {
                continue;
            }
            let (v, ms) = timed(&engine, typo.trim(), false, Lang::En);
            st.add(&v, &targets, ms);
        }
        st.print("en: echte Fehler (Wikipedia)");
    }

    // Richtige Texte: hier darf möglichst nichts passieren
    for lang in ["de", "en"] {
        let Ok(text) = std::fs::read_to_string(dir.join(format!("eval/{lang}_correct.txt"))) else { continue };
        let (mut n, mut auto, mut sugg) = (0, 0, 0);
        let mut examples = Vec::new();
        let mut hints = Vec::new();
        let mut start = true;
        for raw in text.split_whitespace() {
            let w = raw.trim_matches(|c: char| !c.is_alphanumeric());
            let this_start = start;
            start = raw.ends_with(['.', '!', '?', ':']);
            if w.is_empty() {
                continue;
            }
            n += 1;
            let lg = if lang == "de" { Lang::De } else { Lang::En };
            match engine.check_word(w, this_start, Some(lg)) {
                Verdict::AutoFix(f) => {
                    auto += 1;
                    if examples.len() < 40 {
                        examples.push(format!("{w}->{f}"));
                    }
                }
                Verdict::Suggest(s) => {
                    sugg += 1;
                    if hints.len() < 60 {
                        hints.push(format!("{w}{s:?}"));
                    }
                }
                Verdict::Ok => {}
            }
        }
        println!(
            "{lang}: richtiger Text          n={n:<5} FALSCH geändert {:.2}% ({auto}) | nur Hinweis {:.1}% ({sugg})",
            100.0 * auto as f64 / n as f64,
            100.0 * sugg as f64 / n as f64
        );
        if show {
            println!("   falsch geändert: {}", examples.join(", "));
            println!("   Hinweise: {}", hints.join(", "));
        }
    }
}
