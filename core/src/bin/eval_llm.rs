//! Misst das ganze Verfahren an echten Sätzen mit eingebauten Tippfehlern:
//! 1. Kern korrigiert sofort (sicher), 2. KI entscheidet am Satzende über die unsicheren Wörter.
//! Aufruf: cargo run --release --bin eval_llm -- <data_dir> <anzahl_saetze>

use std::path::Path;
use std::time::Instant;
use tippfix_core::{keyboard, llm::Llm, split_punct, Engine, Lang, Verdict};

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

fn add_typo(w: &[char], rng: &mut Rng) -> Vec<char> {
    let mut v = w.to_vec();
    let n = v.len();
    let r = rng.below(100);
    let i = rng.below(n);
    let lower = |c: char| c.to_lowercase().next().unwrap();
    if r < 35 {
        let nb = keyboard::neighbor_keys(lower(v[i]));
        if !nb.is_empty() {
            v[i] = nb[rng.below(nb.len())];
        }
    } else if r < 55 && n >= 2 {
        let i = rng.below(n - 1);
        v.swap(i, i + 1);
    } else if r < 75 && n >= 3 {
        v.remove(i);
    } else if r < 90 {
        let nb = keyboard::neighbor_keys(lower(v[i]));
        if !nb.is_empty() {
            v.insert(i + rng.below(2), nb[rng.below(nb.len())]);
        }
    } else {
        v.insert(i, v[i]);
    }
    // Großschreibung am Wortanfang beibehalten
    if w[0].is_uppercase() && !v[0].is_uppercase() {
        v[0] = v[0].to_uppercase().next().unwrap();
        if let Some(p) = v.iter().skip(1).position(|c| c.is_uppercase()) {
            v[p + 1] = lower(v[p + 1]);
        }
    }
    v
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = Path::new(&args[1]);
    let n_sent: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(100);
    let key = std::fs::read_to_string(std::env::var("LLM_KEY_FILE").expect("LLM_KEY_FILE")).unwrap();
    let llm = Llm::new(9931, key.trim().to_string());
    let engine = Engine::load(dir).unwrap();
    let debug = std::env::var("DEBUG").is_ok();

    for (lang, lg) in [("de", Lang::De), ("en", Lang::En)] {
        let text = std::fs::read_to_string(dir.join(format!("eval/{lang}_{}.txt", std::env::var("SET").unwrap_or("correct".into())))).unwrap();
        let sentences: Vec<Vec<String>> = text
            .split(|c| c == '\n')
            .flat_map(|para| para.split_inclusive(". "))
            .map(|s| s.split_whitespace().map(String::from).collect::<Vec<_>>())
            .filter(|w| (4..=25).contains(&w.len()))
            .collect();
        let mut rng = Rng(0xDEADBEEF12345 + lang.len() as u64);
        // Zähler
        let (mut typos, mut fixed_core, mut fixed_llm, mut wrong_core, mut wrong_llm, mut left) = (0, 0, 0, 0, 0, 0);
        let (mut clean_words, mut clean_broken) = (0, 0);
        let mut llm_ms = 0.0;
        let mut llm_calls = 0;
        let mut examples = Vec::new();
        let mut used = 0;
        let mut si = 0;
        while used < n_sent && si < sentences.len() {
            let orig = &sentences[(si * 7919) % sentences.len()];
            si += 1;
            // Tippfehler einbauen: ca. jedes 4. Wort mit >= 3 Buchstaben
            let mut typed = orig.clone();
            let mut is_typo = vec![false; orig.len()];
            for i in 0..orig.len() {
                let (pre, core, post) = split_punct(&orig[i]);
                if core.chars().count() < 3 || !core.chars().all(|c| c.is_alphabetic()) || rng.below(4) != 0 {
                    continue;
                }
                let mut ch: Vec<char> = core.chars().collect();
                let k = if rng.below(4) == 0 { 2 } else { 1 };
                for _ in 0..k {
                    ch = add_typo(&ch, &mut rng);
                }
                let t: String = ch.into_iter().collect();
                let start = i == 0 || orig[i - 1].ends_with(['.', '!', '?']);
                if t == core || engine.is_valid(&t, start) {
                    continue;
                }
                typed[i] = format!("{pre}{t}{post}");
                is_typo[i] = true;
            }
            if !is_typo.iter().any(|&b| b) {
                continue;
            }
            used += 1;
            // Schritt 1: Kern, Wort für Wort
            let mut cur = typed.clone();
            let mut flagged = Vec::new();
            for i in 0..cur.len() {
                let (pre, core, post) = split_punct(&typed[i]);
                let start = i == 0 || typed[i - 1].ends_with(['.', '!', '?']);
                match engine.check_word(core, start, Some(lg)) {
                    Verdict::AutoFix(f) => cur[i] = format!("{pre}{f}{post}"),
                    Verdict::Suggest(_) => flagged.push(i),
                    Verdict::Ok => {
                        if engine.is_unknown(core, start) {
                            flagged.push(i);
                        }
                    }
                }
            }
            let after_core = cur.clone();
            // Schritt 2: KI für die unsicheren Wörter
            if !flagged.is_empty() {
                let t = Instant::now();
                let marked: Vec<String> = cur
                    .iter()
                    .enumerate()
                    .map(|(i, w)| if flagged.contains(&i) { format!("⟦{w}⟧") } else { w.clone() })
                    .collect();
                let ans = llm
                    .chat(tippfix_core::CONTEXT_PROMPT, &marked.join(" "), (cur.len() * 4 + 16) as u32)
                    .unwrap_or_default();
                let fixes = engine.apply_context_answer(&cur, &flagged, &ans);
                if debug && fixes.len() < flagged.len() {
                    println!("   ? {}\n     => {}", marked.join(" "), ans);
                }
                for (i, f) in fixes {
                    cur[i] = f;
                }
                llm_ms += t.elapsed().as_secs_f64() * 1000.0;
                llm_calls += 1;
            }
            for i in 0..orig.len() {
                if is_typo[i] {
                    typos += 1;
                    if after_core[i] == orig[i] {
                        fixed_core += 1;
                    } else if after_core[i] != typed[i] {
                        wrong_core += 1;
                    } else if cur[i] == orig[i] {
                        fixed_llm += 1;
                    } else if cur[i] != typed[i] {
                        wrong_llm += 1;
                        if examples.len() < 15 {
                            examples.push(format!("{} -> {} (soll {})", typed[i], cur[i], orig[i]));
                        }
                    } else {
                        left += 1;
                    }
                } else {
                    clean_words += 1;
                    if cur[i] != orig[i] {
                        clean_broken += 1;
                        if examples.len() < 15 {
                            examples.push(format!("RICHTIG KAPUTT: {} -> {}", orig[i], cur[i]));
                        }
                    }
                }
            }
        }
        let p = |x: usize| 100.0 * x as f64 / typos.max(1) as f64;
        println!(
            "{lang}: {used} Sätze, {typos} Tippfehler | sofort richtig {:.1}% | KI richtig {:.1}% | GESAMT richtig {:.1}% | falsch (Kern {:.1}%, KI {:.1}%) | übrig {:.1}% | richtige Wörter kaputt {:.2}% | KI Ø {:.0} ms",
            p(fixed_core),
            p(fixed_llm),
            p(fixed_core + fixed_llm),
            p(wrong_core),
            p(wrong_llm),
            p(left),
            100.0 * clean_broken as f64 / clean_words.max(1) as f64,
            llm_ms / llm_calls.max(1) as f64
        );
        for e in &examples {
            println!("   {e}");
        }
    }
}
