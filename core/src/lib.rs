//! Tippfix-Kern: findet Tippfehler und prüft lokale Satzkorrekturen auf sichere Änderungen.
//! Läuft komplett lokal. Kein Netzwerk, keine Dateien außer den Wörterbüchern.

pub mod keyboard;
pub mod llm;

use spellbook::Dictionary;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lang {
    De,
    En,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// Wort ist richtig (oder wird absichtlich nicht angefasst).
    Ok,
    /// Sicher erkannt: automatisch ersetzen.
    AutoFix(String),
    /// Unsicher: nur Vorschläge zeigen, nichts ändern.
    Suggest(Vec<String>),
}

/// Stellschrauben. Werden mit `eval` gemessen und eingestellt.
#[derive(Debug, Clone, Copy)]
pub struct Params {
    pub max_cost: f32,
    pub freq_weight: f32,
    pub auto_max_cost: f32,
    /// Nötiger Vorsprung zum Zweitbesten für eine automatische Korrektur.
    pub auto_margin: f32,
    pub auto_min_len: usize,
    pub auto_min_logfreq: f32,
    /// Kurze Wörter (3 Buchstaben): nur bei einem einzigen billigen Fehler automatisch
    pub short_max_cost: f32,
    /// Ab diesem Abstand muss der Vorsprung zum Zweitbesten größer sein
    pub wide_cost: f32,
    pub wide_margin: f32,
    /// Großgeschrieben mitten im Satz (oft Namen): strenger
    pub name_max_cost: f32,
    pub name_min_logfreq: f32,
    /// Hinweis nur zeigen, wenn der beste Vorschlag nah genug ist
    pub hint_max_cost: f32,
    /// Bonus für Wörter in der Sprache des aktuellen Satzes
    pub lang_bonus: f32,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            max_cost: 2.0,
            freq_weight: 0.15,
            auto_max_cost: 1.0,
            auto_margin: 0.6,
            auto_min_len: 3,
            auto_min_logfreq: 1.0,
            short_max_cost: 0.5,
            wide_cost: 0.6,
            wide_margin: 0.8,
            name_max_cost: 0.8,
            name_min_logfreq: 2.0,
            hint_max_cost: 2.0,
            lang_bonus: 0.35,
        }
    }
}

struct Entry {
    word: String,
    lower: Vec<char>,
    logfreq: f32,
    langs: u8,
}

#[derive(Debug, Clone)]
pub struct Candidate {
    pub word: String,
    pub cost: f32,
    pub score: f32,
    pub logfreq: f32,
    pub noun: bool,
}

pub struct Engine {
    dicts: Vec<Dictionary>,
    vocab: Vec<Entry>,
    /// Schnellsuche (SymSpell-Prinzip): Hash von "Wortanfang mit bis zu 2 gelöschten Buchstaben" -> Wort-Nr.
    /// Sortiert nach Hash, damit die Suche nur ein paar Mikrosekunden dauert.
    index_keys: Vec<u32>,
    index_ids: Vec<u32>,
    user_words: HashSet<String>,
    pub params: Params,
}

impl Engine {
    /// Lädt Wörterbücher (Hunspell) und die vorberechnete Wortliste aus `data_dir`.
    pub fn load(data_dir: &Path) -> Result<Engine, String> {
        let mut dicts = Vec::new();
        for name in ["de_DE_frami", "en_US", "en_GB"] {
            let aff = read(&data_dir.join(format!("{name}.aff")))?;
            let dic = read(&data_dir.join(format!("{name}.dic")))?;
            dicts.push(Dictionary::new(&aff, &dic).map_err(|e| format!("{name}: {e}"))?);
        }
        let mut engine = Engine {
            dicts,
            vocab: Vec::new(),
            index_keys: Vec::new(),
            index_ids: Vec::new(),
            user_words: HashSet::new(),
            params: Params::default(),
        };
        let vocab = read(&data_dir.join("vocab.tsv"))?;
        let mut seen: HashMap<String, usize> = HashMap::new();
        for line in vocab.lines() {
            let mut it = line.split('\t');
            let (Some(lang), Some(word), Some(count)) = (it.next(), it.next(), it.next()) else {
                continue;
            };
            let count: f32 = count.parse().unwrap_or(1.0);
            let bit = if lang == "de" { 1 } else { 2 };
            // gleiches Wort in beiden Sprachen: Häufigkeiten zusammenzählen
            if let Some(&i) = seen.get(word) {
                let e = &mut engine.vocab[i];
                e.logfreq = (10f32.powf(e.logfreq) + count).log10();
                e.langs |= bit;
                continue;
            }
            seen.insert(word.to_string(), engine.vocab.len());
            engine.vocab.push(Entry {
                word: word.to_string(),
                lower: word.to_lowercase().chars().collect(),
                logfreq: count.max(1.0).log10(),
                langs: bit,
            });
        }
        let mut pairs: Vec<(u32, u32)> = Vec::with_capacity(engine.vocab.len() * 22);
        let mut keys = Vec::new();
        for (i, e) in engine.vocab.iter().enumerate() {
            keys.clear();
            index_keys_for(&e.lower, &mut keys);
            pairs.extend(keys.iter().map(|&k| (k, i as u32)));
        }
        pairs.sort_unstable();
        pairs.dedup();
        engine.index_keys = pairs.iter().map(|p| p.0).collect();
        engine.index_ids = pairs.iter().map(|p| p.1).collect();
        Ok(engine)
    }

    pub fn vocab_size(&self) -> usize {
        self.vocab.len()
    }

    /// Eigenes Wort: wird nie korrigiert.
    pub fn add_user_word(&mut self, word: &str) {
        self.user_words.insert(word.to_lowercase());
    }

    /// Ersetzt die komplette Liste eigener Wörter (z. B. nach manuellem Bearbeiten der Datei).
    pub fn set_user_words(&mut self, words: impl IntoIterator<Item = String>) {
        self.user_words.clear();
        for w in words {
            self.user_words.insert(w.to_lowercase());
        }
    }

    /// Ist das Wort in irgendeinem Wörterbuch (oder im eigenen) richtig?
    pub fn is_valid(&self, word: &str, sentence_start: bool) -> bool {
        if self.user_words.contains(&word.to_lowercase()) {
            return true;
        }
        if self.dicts.iter().any(|d| d.check(word)) {
            return true;
        }
        // Satzanfang: "Weil" ist richtig, wenn "weil" richtig ist
        if sentence_start {
            let lower = lowercase_first(word);
            if lower != word && self.dicts.iter().any(|d| d.check(&lower)) {
                return true;
            }
        }
        false
    }

    /// In welcher Sprache ist das Wort richtig? Bit 1 = Deutsch, Bit 2 = Englisch.
    pub fn word_langs(&self, word: &str) -> u8 {
        let mut m = 0;
        if self.dicts[0].check(word) {
            m |= 1;
        }
        if self.dicts[1].check(word) || self.dicts[2].check(word) {
            m |= 2;
        }
        m
    }

    /// Sprache eines Satzes nach Mehrheit der eindeutigen Wörter.
    pub fn guess_lang<'a>(&self, words: impl Iterator<Item = &'a str>) -> Option<Lang> {
        let (mut de, mut en) = (0, 0);
        for w in words {
            match self.word_langs(w) {
                1 => de += 1,
                2 => en += 1,
                _ => {}
            }
        }
        if de == 0 && en == 0 {
            None
        } else if de >= en {
            Some(Lang::De)
        } else {
            Some(Lang::En)
        }
    }

    /// Unbekanntes Wort (kein Wörterbuch kennt es), das nicht übersprungen wird.
    pub fn is_unknown(&self, word: &str, sentence_start: bool) -> bool {
        !should_skip(word) && !word.contains('-') && !self.is_valid(word, sentence_start)
    }

    /// Umlaut-Patzer: Das Wort ist genau ein deutsches Wort mit Umlaut, nur ohne Umlaut-Punkte ("fur"),
    /// mit ganz fehlendem Umlaut ("fr") oder in ASCII-Schreibweise ("fuer"). Das ist ein eindeutiges
    /// Muster und wird deshalb sofort ersetzt. Bedingungen, damit nichts Richtiges kaputtgeht:
    /// - Das getippte Wort ist im Deutschen kein gültiges Wort und steht nicht in den eigenen Wörtern.
    /// - Ist es in einer anderen Sprache gültig ("fr", "fur"), muss der Satz sicher deutsch sein.
    /// - Genau ein häufiges deutsches Wort passt; bei mehreren muss eines klar häufiger sein.
    fn umlaut_slip_possible(&self, word: &str, sentence_start: bool, lang: Option<Lang>) -> bool {
        let typed = word.to_lowercase();
        if typed.chars().count() < 2
            || self.user_words.contains(&typed)
            || !typed.chars().all(|c| c.is_ascii_alphabetic() || matches!(c, 'ä' | 'ö' | 'ü' | 'ß'))
        {
            return false;
        }
        let german_valid = self.word_langs(word) & 1 != 0
            || (sentence_start && self.word_langs(&lowercase_first(word)) & 1 != 0);
        if german_valid {
            return false;
        }
        match lang {
            Some(Lang::De) => true,
            Some(Lang::En) => false,
            None => !self.is_valid(word, sentence_start),
        }
    }

    /// Wählt aus den Kandidaten den Umlaut-Patzer-Treffer. Er muss der beste Kandidat überhaupt sein.
    /// Ohne klaren Abstand zum Zweitbesten wird nicht geraten, denn "gbe" meint eher "gebe" als "gäbe".
    fn pick_umlaut_slip(&self, word: &str, cands: &[Candidate]) -> Option<String> {
        let typed = word.to_lowercase();
        let best = cands.first()?;
        if self.word_langs(&best.word) & 1 == 0 || best.logfreq < if best.noun { 3.0 } else { 2.0 } {
            return None;
        }
        let ascii_only = match_umlaut_slip(&typed, &best.word)?;
        if !ascii_only {
            let margin = cands.get(1).map(|c| c.score - best.score).unwrap_or(f32::INFINITY);
            if margin < 0.25 {
                return None;
            }
        }
        Some(best.word.clone())
    }

    /// Prüft ein fertig getipptes Wort.
    /// `lang`: Sprache des aktuellen Satzes, falls schon bekannt.
    pub fn check_word(&self, word: &str, sentence_start: bool, lang: Option<Lang>) -> Verdict {
        if should_skip(word) {
            return Verdict::Ok;
        }
        // Bindestrich-Wörter (E-Mail-Adresse, Max-Planck) nie anfassen
        if word.contains('-') {
            return Verdict::Ok;
        }
        // Typische Umlaut-Patzer im deutschen Satz: "fr", "fur", "fuer" -> "für"
        let slip_possible = self.umlaut_slip_possible(word, sentence_start, lang);
        if self.is_valid(word, sentence_start) {
            if slip_possible {
                let cands = self.candidates(word, sentence_start, Some(Lang::De));
                if let Some(fix) = self.pick_umlaut_slip(word, &cands) {
                    return Verdict::AutoFix(fix);
                }
            }
            if let Some(suggestions) = self.context_suggestions(word, sentence_start, lang) {
                return Verdict::Suggest(suggestions);
            }
            return Verdict::Ok;
        }
        let cands = self.candidates(word, sentence_start, lang);
        if slip_possible
            && let Some(fix) = self.pick_umlaut_slip(word, &cands)
        {
            return Verdict::AutoFix(fix);
        }
        self.decide(word, sentence_start, &cands)
    }

    fn context_suggestions(&self, word: &str, sentence_start: bool, lang: Option<Lang>) -> Option<Vec<String>> {
        let lang = lang?;
        if self.user_words.contains(&word.to_lowercase()) {
            return None;
        }

        let typed_cap = word.chars().next().is_some_and(|c| c.is_uppercase());
        if typed_cap && !sentence_start {
            return None;
        }

        let target_lang = lang_bit(lang);
        let source_is_valid_in_lang = self.word_langs(word) & target_lang != 0;
        let max_cost = if word.chars().count() <= 3 { self.params.short_max_cost } else { self.params.auto_max_cost };
        let candidates = self.candidates(word, sentence_start, Some(lang));
        let source_logfreq = candidates
            .iter()
            .find(|c| c.word.eq_ignore_ascii_case(word))
            .map(|c| c.logfreq);
        if source_is_valid_in_lang && source_logfreq.is_none() {
            return None;
        }
        let source_logfreq = source_logfreq.unwrap_or(0.0);
        let suggestions: Vec<String> = candidates
            .into_iter()
            .filter(|c| {
                let candidate_word = if sentence_start { lowercase_first(&c.word) } else { c.word.clone() };
                c.cost <= max_cost
                    && !c.word.eq_ignore_ascii_case(word)
                    && self.word_langs(&candidate_word) & target_lang != 0
                    && !(typed_cap && sentence_start && c.noun)
                    && (!source_is_valid_in_lang || c.logfreq >= source_logfreq + 1.0)
            })
            .take(3)
            .map(|c| c.word)
            .collect();
        (!suggestions.is_empty()).then_some(suggestions)
    }

    fn decide(&self, word: &str, sentence_start: bool, cands: &[Candidate]) -> Verdict {
        let p = &self.params;
        let name_like = !sentence_start && word.chars().next().is_some_and(|c| c.is_uppercase());
        let Some(best) = cands.first() else {
            return Verdict::Ok; // unbekanntes Wort ohne Vorschlag: in Ruhe lassen (z. B. Namen)
        };
        let hint_max = if name_like { p.name_max_cost.max(1.0) } else { p.hint_max_cost };
        if best.cost > hint_max {
            return Verdict::Ok; // zu weit weg: lieber nichts sagen
        }
        let margin = cands.get(1).map(|c| c.score - best.score).unwrap_or(f32::INFINITY);
        let len = word.chars().count();
        let mut auto = best.cost <= p.auto_max_cost
            && margin >= p.auto_margin
            && len >= p.auto_min_len
            && best.logfreq >= p.auto_min_logfreq;
        if len <= 3 && best.cost > p.short_max_cost {
            auto = false;
        }
        if best.cost > p.wide_cost && margin < p.wide_margin {
            auto = false;
        }
        if name_like && !(best.noun && best.cost <= p.name_max_cost && best.logfreq >= p.name_min_logfreq) {
            auto = false;
        }
        if auto {
            Verdict::AutoFix(best.word.clone())
        } else {
            Verdict::Suggest(cands.iter().take(3).map(|c| c.word.clone()).collect())
        }
    }

    /// Kandidaten, beste zuerst.
    pub fn candidates(&self, word: &str, sentence_start: bool, lang: Option<Lang>) -> Vec<Candidate> {
        let p = &self.params;
        let typed: Vec<char> = word.to_lowercase().chars().collect();
        let typed_cap = word.chars().next().is_some_and(|c| c.is_uppercase());
        let mut out: Vec<Candidate> = Vec::new();
        let mut keys = Vec::new();
        index_keys_for(&typed, &mut keys);
        keys.sort_unstable();
        keys.dedup();
        let mut ids: Vec<u32> = Vec::new();
        for k in keys {
            let start = self.index_keys.partition_point(|&x| x < k);
            let end = start + self.index_keys[start..].partition_point(|&x| x == k);
            ids.extend_from_slice(&self.index_ids[start..end]);
        }
        ids.sort_unstable();
        ids.dedup();
        {
            for id in ids {
                let e = &self.vocab[id as usize];
                if e.lower.len() < 2 {
                    continue; // Einzelbuchstaben ("f", "r") sind nie die gemeinte Korrektur
                }
                let Some(mut cost) = weighted_distance(&typed, &e.lower, p.max_cost) else {
                    continue;
                };
                let entry_cap = e.word.chars().next().is_some_and(|c| c.is_uppercase());
                if entry_cap && !typed_cap && !sentence_start {
                    cost += 0.1; // Nomen klein getippt
                } else if typed_cap && !entry_cap && !sentence_start {
                    cost += 0.15; // groß getippt, Wort ist klein (oft Verb als Nomen: "das Laufen")
                }
                if cost > p.max_cost {
                    continue;
                }
                let mut out_word = e.word.clone();
                if typed_cap && !entry_cap {
                    out_word = uppercase_first(&out_word);
                }
                let bonus = match lang {
                    Some(Lang::De) if e.langs & 1 != 0 => p.lang_bonus,
                    Some(Lang::En) if e.langs & 2 != 0 => p.lang_bonus,
                    _ => 0.0,
                };
                out.push(Candidate {
                    word: out_word,
                    cost,
                    score: cost - p.freq_weight * e.logfreq - bonus,
                    logfreq: e.logfreq,
                    noun: entry_cap,
                });
            }
        }
        out.sort_by(|a, b| a.score.total_cmp(&b.score));
        let mut seen = HashSet::new();
        out.retain(|c| seen.insert(c.word.clone()));
        out
    }
}

fn lang_bit(lang: Lang) -> u8 {
    match lang {
        Lang::De => 1,
        Lang::En => 2,
    }
}

impl Engine {
    /// Zweite Meinung vom lokalen KI-Modell für unsichere Wörter im Satz.
    /// `words`: der Satz Wort für Wort (ohne Satzzeichen-Trennung, so wie getippt).
    /// `flagged`: Positionen der unsicheren Wörter. Nur diese dürfen sich ändern.
    /// Gibt (Position, neues Wort) zurück – nur wenn das neue Wort laut Wörterbuch richtig
    /// und nah am getippten Wort ist.
    pub fn context_fix(&self, llm: &llm::Llm, words: &[String], flagged: &[usize]) -> Vec<(usize, String)> {
        if flagged.is_empty() {
            return vec![];
        }
        let marked: Vec<String> = words
            .iter()
            .enumerate()
            .map(|(i, w)| if flagged.contains(&i) { format!("⟦{w}⟧") } else { w.clone() })
            .collect();
        let system = CONTEXT_PROMPT;
        let start = Instant::now();
        let Ok(answer) = llm.chat(system, &marked.join(" "), (words.len() * 4 + 16) as u32) else {
            return vec![];
        };
        let llm_ms = start.elapsed().as_millis() as u64;
        let mut reject_reason: Option<String> = None;
        let fixes = self.apply_context_answer_with_reason(words, flagged, &answer, &mut reject_reason);
        if tippfix_debug_enabled() {
            let accepted = if fixes.is_empty() { "nein" } else { "ja" };
            let llm_out = answer.lines().next().unwrap_or(&answer).replace(['\n', '\r'], " ");
            eprintln!(
                "[tippfix-ai] path=context_fix llm_ms={llm_ms} accepted={accepted} reject_reason={:?} original=\"{}\" llm_out=\"{}\"",
                reject_reason,
                words.join(" "),
                llm_out,
            );
        }
        fixes
    }

    fn sentence_context_flags(&self, words: &[String], lang: Lang) -> Vec<usize> {
        words
            .iter()
            .enumerate()
            .filter_map(|(i, word)| {
                let core = split_punct(word).1;
                let sentence_start = i == 0
                    || words[..i]
                        .iter()
                        .rev()
                        .find(|previous| !split_punct(previous).1.is_empty())
                        .is_some_and(|previous| previous.ends_with(['.', '!', '?']));
                matches!(self.check_word(core, sentence_start, Some(lang)), Verdict::Suggest(_)).then_some(i)
            })
            .collect()
    }

    /// Korrigiert einen abgeschlossenen Satz lokal, auch wenn kein einzelnes Wort falsch geschrieben ist.
    pub fn correct_sentence(&self, llm: &llm::Llm, sentence: &str) -> Option<String> {
        let words: Vec<&str> = sentence.split_whitespace().collect();
        if words.is_empty() || words.len() > 60 {
            return None;
        }
        let lang = self.guess_lang(words.iter().map(|word| split_punct(word).1))?;
        let prompt = match lang {
            Lang::De => GERMAN_SENTENCE_PROMPT,
            Lang::En => ENGLISH_SENTENCE_PROMPT,
        };
        let start = Instant::now();
        let answer = llm.chat(prompt, sentence, (words.len() as u32 * 8 + 24).min(512)).ok()?;
        let llm_ms = start.elapsed().as_millis() as u64;
        let mut reject_reason: Option<String> = None;
        if let Some(corrected) = self.apply_sentence_answer_with_reason(sentence, &answer, &mut reject_reason) {
            if tippfix_debug_enabled() {
                eprintln!(
                    "[tippfix-ai] mode=satzkorrektur path=correct_sentence llm_ms={llm_ms} accepted=ja reject_reason=- fallback=nein",
                );
            }
            return Some(corrected);
        }

        let sentence_words: Vec<String> = words.iter().map(|word| (*word).to_string()).collect();
        let flagged = self.sentence_context_flags(&sentence_words, lang);
        let fixes = self.context_fix(llm, &sentence_words, &flagged);
        let result = join_context_fixes(&sentence_words, &fixes);
        if tippfix_debug_enabled() {
            let llm_out = answer.lines().next().unwrap_or(&answer).replace(['\n', '\r'], " ");
            eprintln!(
                "[tippfix-ai] mode=satzkorrektur path=correct_sentence llm_ms={llm_ms} accepted=nein reject_reason={:?} fallback=ja original=\"{}\" llm_out=\"{}\"",
                reject_reason,
                sentence,
                llm_out,
            );
        }
        result
    }

    /// Nimmt nur kleine, lexikalisch plausible Änderungen einer Satzkorrektur an.
    pub fn apply_sentence_answer(&self, sentence: &str, answer: &str) -> Option<String> {
        let mut reject_reason = None;
        self.apply_sentence_answer_with_reason(sentence, answer, &mut reject_reason)
    }

    fn apply_sentence_answer_with_reason(
        &self,
        sentence: &str,
        answer: &str,
        reject_reason: &mut Option<String>,
    ) -> Option<String> {
        let corrected = answer.replace(['⟦', '⟧'], "");
        let corrected = corrected.trim();
        let input_ends_sentence = sentence.trim_end().chars().last().is_some_and(|c| matches!(c, '.' | '!' | '?'));
        let output_ends_sentence = corrected.chars().last().is_some_and(|c| matches!(c, '.' | '!' | '?'));
        if corrected.is_empty()
            || corrected.contains(['\n', '\r'])
            || corrected.chars().count() > sentence.chars().count() + 32
            || corrected == sentence.trim()
            || (input_ends_sentence && !output_ends_sentence)
        {
            *reject_reason = Some("fruehe_pruefung".to_string());
            return None;
        }

        let original_words: Vec<&str> = sentence.split_whitespace().collect();
        let corrected_words: Vec<&str> = corrected.split_whitespace().collect();
        if original_words.is_empty() || corrected_words.len() > original_words.len() + 2 {
            *reject_reason = Some("wortzahl".to_string());
            return None;
        }

        let (original_raw_cores, orig_starts_sentence) = extract_word_cores(&original_words);
        let original_cores: Vec<String> = original_raw_cores.iter().map(|word| word.to_lowercase()).collect();
        let (corrected_raw_cores, corr_starts_sentence) = extract_word_cores(&corrected_words);
        let corrected_cores: Vec<String> = corrected_raw_cores.iter().map(|word| word.to_lowercase()).collect();
        if original_cores.is_empty() || corrected_cores.is_empty() {
            *reject_reason = Some("leere_kerne".to_string());
            return None;
        }
        let edits = word_edit_script(&original_cores, &corrected_cores);
        // Full sentences can contain several independent typos. Keep a bounded budget,
        // while validating each proposed edit below for lexical and semantic plausibility.
        let edit_budget = (2 + original_cores.len().div_ceil(4)).min(8);
        if edits.len() > edit_budget {
            *reject_reason = Some("edit_budget".to_string());
            return None;
        }

        let lang = self.guess_lang(original_words.iter().map(|word| split_punct(word).1))?;
        let mut replaced_orig = vec![false; original_cores.len()];
        let mut replaced_corr = vec![false; corrected_cores.len()];
        for edit in &edits {
            match *edit {
                WordEdit::Replace(old_index, new_index) => {
                    replaced_orig[old_index] = true;
                    replaced_corr[new_index] = true;
                    let old = &original_cores[old_index];
                    let new = &corrected_cores[new_index];
                    let new_original = corrected_raw_cores[new_index];
                    let starts_sentence = orig_starts_sentence[old_index];
                    let new_starts_sentence = corr_starts_sentence[new_index];
                    let source_is_capitalized = original_raw_cores[old_index]
                        .chars()
                        .next()
                        .is_some_and(char::is_uppercase);
                    let compound_join = is_compound_join(old_index, new, &original_cores);
                    let compound_split = is_compound_split(old, new_index, &corrected_cores);
                    let source_is_typo = !self.is_valid_in_lang(original_raw_cores[old_index], starts_sentence, lang);
                    // Im Deutschen dürfen Tippfehler in großgeschriebenen Substantiven korrigiert werden;
                    // die harte Sperre für Großschreibung mitten im Satz bleibt nur für Nicht-Deutsch aktiv.
                    let hard_capitalized_block =
                        source_is_capitalized && !starts_sentence && !compound_join && !compound_split && lang != Lang::De;
                    if hard_capitalized_block
                        || (!self.is_valid_in_lang(new_original, new_starts_sentence, lang) && !compound_join)
                        || (!plausible_sentence_replacement(
                            old,
                            new,
                            old_index,
                            &original_cores,
                            source_is_typo,
                            source_is_capitalized,
                        ) && !compound_split)
                    {
                        *reject_reason = Some(format!("replace({old}->{new})"));
                        return None;
                    }
                }
                WordEdit::Insert(new_index) => {
                    replaced_corr[new_index] = true;
                    let new = &corrected_cores[new_index];
                    // Getrenntschreibung: eingefügtes Wort bildet mit einem Nachbarn exakt ein Originalwort
                    // (z. B. gutes + beispiel == gutesbeispiel), daher auch ohne Funktionswort erlauben.
                    let compound_split = is_part_of_compound_split(new_index, &original_cores, &corrected_cores);
                    if !self.is_valid_in_lang(corrected_raw_cores[new_index], corr_starts_sentence[new_index], lang)
                        || (!is_function_word(new) && !compound_split)
                    {
                        *reject_reason = Some(format!("insert({new})"));
                        return None;
                    }
                }
                WordEdit::Delete(old_index) => {
                    replaced_orig[old_index] = true;
                    let old = &original_cores[old_index];
                    if is_negation(old)
                        || (!is_function_word(old)
                            && !is_redundant_in_compound(old_index, &original_cores, &corrected_cores))
                    {
                        *reject_reason = Some(format!("delete({old})"));
                        return None;
                    }
                }
            }
        }

        // Reine Groß-/Kleinschreibungsänderungen prüfen:
        // Eigennamen/unbekannte Wörter mitten im Satz dürfen nicht still kleingeschrieben werden.
        let kept_orig: Vec<usize> = (0..original_cores.len()).filter(|&i| !replaced_orig[i]).collect();
        let kept_corr: Vec<usize> = (0..corrected_cores.len()).filter(|&j| !replaced_corr[j]).collect();
        if kept_orig.len() == kept_corr.len() {
            for (&oi, &ci) in kept_orig.iter().zip(kept_corr.iter()) {
                let orig_raw = original_raw_cores[oi];
                let corr_raw = corrected_raw_cores[ci];
                if orig_raw == corr_raw {
                    continue;
                }
                let orig_cap = orig_raw.chars().next().is_some_and(char::is_uppercase);
                let corr_cap = corr_raw.chars().next().is_some_and(char::is_uppercase);
                if orig_cap && !corr_cap {
                    // Kleinschreiben nur erlauben, wenn die kleingeschriebene Form in der Sprache gültig ist
                    // und das ursprüngliche Wort kein unbekannter Eigenname war.
                    if !self.is_valid_in_lang(corr_raw, false, lang)
                        || !self.is_valid_in_lang(orig_raw, orig_starts_sentence[oi], lang)
                    {
                        *reject_reason = Some(format!("kapitalisierung({orig_raw}->{corr_raw})"));
                        return None;
                    }
                }
            }
        }

        let punctuation_delta = punctuation_count(sentence).abs_diff(punctuation_count(corrected));
        let max_punct_delta = 4.max(original_cores.len() / 4);
        if punctuation_delta > max_punct_delta {
            *reject_reason = Some("interpunktion".to_string());
            return None;
        }
        Some(corrected.to_string())
    }

    fn is_valid_in_lang(&self, word: &str, sentence_start: bool, lang: Lang) -> bool {
        if !self.is_valid(word, sentence_start) {
            return false;
        }
        let bit = lang_bit(lang);
        self.word_langs(word) & bit != 0
            || (sentence_start && self.word_langs(&lowercase_first(word)) & bit != 0)
            || self.user_words.contains(&word.to_lowercase())
    }

    /// Prüft die Antwort der KI und übernimmt nur sichere Änderungen.
    pub fn apply_context_answer(&self, words: &[String], flagged: &[usize], answer: &str) -> Vec<(usize, String)> {
        let mut reject_reason = None;
        self.apply_context_answer_with_reason(words, flagged, answer, &mut reject_reason)
    }

    fn apply_context_answer_with_reason(
        &self,
        words: &[String],
        flagged: &[usize],
        answer: &str,
        reject_reason: &mut Option<String>,
    ) -> Vec<(usize, String)> {
        let answer = answer.replace(['⟦', '⟧'], "");
        let out: Vec<&str> = answer.split_whitespace().collect();
        if out.len() != words.len() {
            *reject_reason = Some("kontext_wortzahl".to_string());
            return vec![]; // Antwort passt nicht Wort für Wort: lieber nichts tun
        }
        let mut fixes = Vec::new();
        for &i in flagged {
            let (pre, core, post) = split_punct(&words[i]);
            let (opre, ocore, opost_raw) = split_punct(out[i]);
            let opost = if i + 1 == out.len() && post.is_empty() && matches!(opost_raw, "." | "!" | "?") {
                ""
            } else {
                opost_raw
            };
            if pre != opre || post != opost || ocore == core || ocore.is_empty() {
                *reject_reason = Some(format!("kontext_unveraendert({i})"));
                continue;
            }
            let start = i == 0 || words[i - 1].ends_with(['.', '!', '?']);
            if !self.is_valid(ocore, start) {
                *reject_reason = Some(format!("kontext_ungueltig({i})"));
                continue;
            }
            let a: Vec<char> = core.to_lowercase().chars().collect();
            let b: Vec<char> = ocore.to_lowercase().chars().collect();
            // Für unbekannte Wörter längenabhängig bis max. 2.8 skalieren (z. B. tasstuar -> Tastatur);
            // gültige Wörter bleiben streng bei 2.0.
            let max_dist = if !self.is_valid(core, start) {
                2.0 + (a.len().max(b.len()).saturating_sub(6) as f32 * 0.25).min(0.8)
            } else {
                2.0
            };
            if weighted_distance(&a, &b, max_dist).is_none() {
                *reject_reason = Some(format!("kontext_distanz({i})"));
                continue; // KI hat ein ganz anderes Wort erfunden
            }
            fixes.push((i, format!("{pre}{ocore}{post}")));
        }
        fixes
    }
}

fn tippfix_debug_enabled() -> bool {
    std::env::var_os("TIPPFIX_DEBUG").is_some_and(|v| !v.is_empty() && v != "0")
}

fn extract_word_cores<'a>(words: &[&'a str]) -> (Vec<&'a str>, Vec<bool>) {
    let mut cores = Vec::with_capacity(words.len());
    let mut starts = Vec::with_capacity(words.len());
    let mut next_starts = true;
    for &word in words {
        let (_, core, post) = split_punct(word);
        if !core.is_empty() {
            cores.push(core);
            starts.push(next_starts);
            next_starts = post.ends_with(['.', '!', '?']);
        } else if word.ends_with(['.', '!', '?']) {
            next_starts = true;
        }
    }
    (cores, starts)
}

#[derive(Clone, Copy, Debug)]
enum WordEdit {
    Replace(usize, usize),
    Insert(usize),
    Delete(usize),
}

fn word_edit_script(original: &[String], corrected: &[String]) -> Vec<WordEdit> {
    let rows = original.len() + 1;
    let cols = corrected.len() + 1;
    let mut distance = vec![0usize; rows * cols];
    for i in 0..rows {
        distance[i * cols] = i;
    }
    for (j, cell) in distance.iter_mut().enumerate().take(cols) {
        *cell = j;
    }
    for i in 1..rows {
        for j in 1..cols {
            let replace_cost = usize::from(original[i - 1] != corrected[j - 1]);
            distance[i * cols + j] = (distance[(i - 1) * cols + j] + 1)
                .min(distance[i * cols + j - 1] + 1)
                .min(distance[(i - 1) * cols + j - 1] + replace_cost);
        }
    }

    let (mut i, mut j) = (original.len(), corrected.len());
    let mut edits = Vec::new();
    while i > 0 || j > 0 {
        if i > 0 && j > 0 && original[i - 1] == corrected[j - 1] && distance[i * cols + j] == distance[(i - 1) * cols + j - 1] {
            i -= 1;
            j -= 1;
        } else if i > 0
            && is_function_word(&original[i - 1])
            && distance[i * cols + j] == distance[(i - 1) * cols + j] + 1
        {
            // When alignment ties, drop a redundant function word before treating it as a typo.
            edits.push(WordEdit::Delete(i - 1));
            i -= 1;
        } else if j > 0 && distance[i * cols + j] == distance[i * cols + j - 1] + 1 {
            edits.push(WordEdit::Insert(j - 1));
            j -= 1;
        } else if i > 0 && j > 0 && distance[i * cols + j] == distance[(i - 1) * cols + j - 1] + 1 {
            edits.push(WordEdit::Replace(i - 1, j - 1));
            i -= 1;
            j -= 1;
        } else {
            edits.push(WordEdit::Delete(i - 1));
            i -= 1;
        }
    }
    edits.reverse();
    edits
}

fn join_context_fixes(words: &[String], fixes: &[(usize, String)]) -> Option<String> {
    if fixes.is_empty() {
        return None;
    }
    let mut corrected = words.to_vec();
    for (index, replacement) in fixes {
        *corrected.get_mut(*index)? = replacement.clone();
    }
    Some(corrected.join(" "))
}

fn plausible_sentence_replacement(
    old: &str,
    new: &str,
    old_index: usize,
    original: &[String],
    source_is_typo: bool,
    source_is_capitalized: bool,
) -> bool {
    // Gültige Wörterbuchwörter bleiben streng bei 1.5, damit die KI keine Synonyme erfindet.
    // Großgeschriebene unbekannte Wörter (Substantiv-Tippfehler, Satzanfang, mögliche Eigennamen)
    // bleiben streng bei 1.0: jeder 1-Tasten-Tippfehler (Hute -> Heute 0.8, Problme -> Problem 0.4,
    // Compuer -> Computer 0.8) passt durch, mehrfache Abweichungen wie Eigennamen-Verfälschungen
    // (Wigand -> Wiegend = 1.4) werden sicher blockiert.
    // Kleingeschriebene unbekannte Wörter skalieren längenabhängig von 2.2 bis max. 3.0.
    let max_dist = if !source_is_typo {
        1.5
    } else if source_is_capitalized {
        1.0
    } else {
        2.2 + (old.chars().count().max(new.chars().count()).saturating_sub(6) as f32 * 0.25).min(0.8)
    };
    if weighted_distance(&old.chars().collect::<Vec<_>>(), &new.chars().collect::<Vec<_>>(), max_dist).is_some()
        || matches!(
            (old, new),
            ("ne", "eine")
                | ("wie", "als")
                | ("als", "wie")
                | ("den", "denn")
                | ("denn", "den")
                | ("das", "dass")
                | ("dass", "das")
                | ("seit", "seid")
                | ("seid", "seit")
                | ("wieder", "wider")
                | ("wider", "wieder")
        )
        || german_inflection_related(old, new)
    {
        return true;
    }
    is_compound_join(old_index, new, original)
}

fn is_compound_join(old_index: usize, new: &str, original: &[String]) -> bool {
    (old_index > 0 && format!("{}{}", original[old_index - 1], original[old_index]) == new)
        || original.get(old_index + 1).is_some_and(|next| format!("{}{}", original[old_index], next) == new)
}

/// Originalwort ist die Konkatenation zweier aufeinanderfolgender Korrekturwörter
/// an `new_index` (getrenntes Schreiben / fehlendes Leerzeichen), z. B. "gutesbeispiel" == "gutes" + "beispiel".
fn is_compound_split(old: &str, new_index: usize, corrected: &[String]) -> bool {
    (new_index > 0 && format!("{}{}", corrected[new_index - 1], corrected[new_index]) == old)
        || corrected
            .get(new_index + 1)
            .is_some_and(|next| format!("{}{}", corrected[new_index], next) == old)
}

/// Eingefügtes Wort bildet mit einem direkten Nachbarn in `corrected` exakt ein Originalwort.
fn is_part_of_compound_split(new_index: usize, original: &[String], corrected: &[String]) -> bool {
    (new_index > 0
        && original
            .iter()
            .any(|word| word == &format!("{}{}", corrected[new_index - 1], corrected[new_index])))
        || corrected.get(new_index + 1).is_some_and(|next| {
            let compound = format!("{}{}", corrected[new_index], next);
            original.iter().any(|word| word == &compound)
        })
}

fn german_inflection_related(old: &str, new: &str) -> bool {
    let old_stem = old.strip_suffix("en").or_else(|| old.strip_suffix('n'));
    let Some(new_stem) = new.strip_prefix("ge").and_then(|word| word.strip_suffix("et").or_else(|| word.strip_suffix('t'))) else {
        return false;
    };
    old_stem == Some(new_stem)
}

fn is_redundant_in_compound(index: usize, original: &[String], corrected: &[String]) -> bool {
    original.get(index + 1).is_some_and(|next| {
        let compound = format!("{}{}", original[index], next);
        corrected.iter().any(|word| word == &compound)
    }) || (index > 0
        && corrected.iter().any(|word| word == &format!("{}{}", original[index - 1], original[index])))
}

fn is_function_word(word: &str) -> bool {
    matches!(
        word,
        "a" | "an"
            | "and"
            | "are"
            | "as"
            | "at"
            | "be"
            | "been"
            | "but"
            | "by"
            | "can"
            | "could"
            | "did"
            | "do"
            | "does"
            | "for"
            | "from"
            | "had"
            | "has"
            | "have"
            | "he"
            | "her"
            | "him"
            | "his"
            | "i"
            | "if"
            | "in"
            | "into"
            | "is"
            | "it"
            | "its"
            | "me"
            | "my"
            | "of"
            | "on"
            | "or"
            | "our"
            | "she"
            | "should"
            | "so"
            | "that"
            | "the"
            | "their"
            | "them"
            | "they"
            | "this"
            | "to"
            | "was"
            | "we"
            | "were"
            | "will"
            | "with"
            | "would"
            | "you"
            | "your"
            | "aber"
            | "als"
            | "am"
            | "auch"
            | "auf"
            | "aus"
            | "bei"
            | "dass"
            | "dem"
            | "den"
            | "denn"
            | "der"
            | "des"
            | "die"
            | "dies"
            | "doch"
            | "du"
            | "durch"
            | "ein"
            | "eine"
            | "einem"
            | "einen"
            | "einer"
            | "eines"
            | "er"
            | "es"
            | "für"
            | "gegen"
            | "hat"
            | "hast"
            | "haben"
            | "ich"
            | "ihm"
            | "ihn"
            | "ihr"
            | "im"
            | "ist"
            | "man"
            | "mit"
            | "nach"
            | "neben"
            | "oder"
            | "ohne"
            | "sie"
            | "sind"
            | "um"
            | "und"
            | "uns"
            | "unter"
            | "von"
            | "vor"
            | "war"
            | "waren"
            | "weil"
            | "welche"
            | "wenn"
            | "wer"
            | "wie"
            | "wird"
            | "wir"
            | "wurde"
            | "wurden"
            | "zu"
            | "zum"
            | "zur"
            | "werden"
    )
}

fn is_negation(word: &str) -> bool {
    matches!(word, "not" | "never" | "no" | "nicht" | "nichts" | "nie" | "niemals" | "kein" | "keine" | "keinen" | "keinem")
}

fn punctuation_count(text: &str) -> usize {
    text.chars().filter(|c| !c.is_alphanumeric() && !c.is_whitespace()).count()
}

/// Trennt Satzzeichen vorne/hinten ab: "(Haus)," -> ("(", "Haus", "),")
pub fn split_punct(w: &str) -> (&str, &str, &str) {
    let start = w.find(|c: char| c.is_alphanumeric()).unwrap_or(w.len());
    let end = w.rfind(|c: char| c.is_alphanumeric()).map(|i| i + w[i..].chars().next().unwrap().len_utf8()).unwrap_or(start);
    (&w[..start], &w[start..end.max(start)], &w[end.max(start)..])
}

pub const CONTEXT_PROMPT: &str = "Du korrigierst Tippfehler in deutschen oder englischen Sätzen. \
Berücksichtige immer Sprache und ganzen Satz. Auch ein gültiges Wörterbuchwort kann falsch sein, wenn ein ähnlich geschriebenes Wort im Kontext klar gemeint ist. \
Nur Wörter in ⟦ ⟧ dürfen geändert werden. Ersetze jedes markierte Wort durch das im Kontext gemeinte Wort. \
Ist ein markiertes Wort ein Name oder im Satz richtig, lass es so. Bewahre die Satzzeichen genau und füge keine hinzu oder entferne keine. \
Alle anderen Wörter bleiben genau gleich. \
Antworte nur mit dem ganzen Satz, ohne ⟦ ⟧, ohne Erklärung.";

const GERMAN_SENTENCE_PROMPT: &str = "Du korrigierst deutsche Rechtschreibung, Grammatik, Groß- und Kleinschreibung und Satzzeichen. \
Mache nur minimale Änderungen. Erhalte Aussage, Ton und Satzbau; paraphrasiere nicht und ersetze Aktiv nicht durch Passiv. \
Ergänze kurze fehlende Wörter nur, wenn der Satz sonst grammatikalisch unvollständig ist. \
Wenn ein Subjekt fehlt, ergänze ein neutrales Subjekt wie „man“, statt den Satz ins Passiv umzubauen. \
Bei einem Vergleich mit einem Komparativ wie „kälter“ steht im Standarddeutschen „als“, nicht „wie“. \
„denn“ ist eine Partikel; „den“ ist ein Artikel oder Pronomen. Unterscheide auch „wen“ und „wenn“: In der Bedingung „wenn du willst“ steht „wenn“. Bei der Tippfehlerfolge „du kanst du wen du willst“ korrigiere zu „Du kannst, wenn du willst.“ und entferne das doppelte „du“. \
Bei mehreren plausiblen Bedeutungen ändere die Stelle nicht. Gib nur den korrigierten Satz aus, ohne Anführungszeichen oder Erklärung.";

const ENGLISH_SENTENCE_PROMPT: &str = "Correct English spelling, grammar, capitalization, and punctuation with minimal changes. \
Preserve the meaning, tone, and sentence structure. Do not paraphrase or change active voice to passive. \
Add a short missing word only when required for grammatical completeness. \
If multiple meanings are plausible, leave the wording unchanged. Return only the corrected sentence, without quotation marks or explanation.";

/// Prüft, ob `typed` (kleingeschrieben) eine typische Umlaut-Fehlschreibung von `word` ist:
/// - Umlaut ganz weg ("fr" -> "für")
/// - Umlaut-Punkte vergessen ("fur" -> "für", auch bei Mehrfach-Umlauten wie "überprufung" -> "überprüfung")
/// - ASCII-Schreibweise ("fuer" -> "für", "ueberpruefung" -> "überprüfung")
///
/// Gibt `Some(true)` bei reiner ASCII-Umschreibung (ae/oe/ue/ss), `Some(false)` bei fehlenden Punkten/Umlaut zurück.
fn match_umlaut_slip(typed: &str, word: &str) -> Option<bool> {
    let lower = word.to_lowercase();
    if typed == lower || !lower.chars().any(|c| matches!(c, 'ä' | 'ö' | 'ü' | 'ß')) {
        return None;
    }
    let stripped: String = lower.chars().filter(|c| !matches!(c, 'ä' | 'ö' | 'ü')).collect();
    if typed == stripped {
        return Some(false);
    }
    let t_chars: Vec<char> = typed.chars().collect();
    let w_chars: Vec<char> = lower.chars().collect();
    // Teilweise oder vollständig vergessene Umlaut-Punkte (ä->a, ö->o, ü->u, ß->s)
    if t_chars.len() == w_chars.len()
        && t_chars.iter().zip(&w_chars).all(|(&tc, &wc)| tc == wc || keyboard::umlaut_pair(tc, wc))
    {
        return Some(false);
    }
    // Teilweise oder vollständige ASCII-Umschreibung (ä->ae, ö->oe, ü->ue, ß->ss)
    let mut ti = 0;
    let mut used_ascii = false;
    for &wc in &w_chars {
        if ti < t_chars.len() && t_chars[ti] == wc {
            ti += 1;
            continue;
        }
        let pair = match wc {
            'ä' => Some(('a', 'e')),
            'ö' => Some(('o', 'e')),
            'ü' => Some(('u', 'e')),
            'ß' => Some(('s', 's')),
            _ => None,
        };
        if let Some((a, b)) = pair
            && ti + 1 < t_chars.len()
            && t_chars[ti] == a
            && t_chars[ti + 1] == b
        {
            ti += 2;
            used_ascii = true;
            continue;
        }
        return None;
    }
    if ti == t_chars.len() && used_ascii { Some(true) } else { None }
}

const PREFIX: usize = 7;

fn hash_chars(s: &[char]) -> u32 {
    // FNV-1a, 32 bit
    let mut h: u32 = 0x811c9dc5;
    for &c in s {
        h ^= c as u32;
        h = h.wrapping_mul(0x01000193);
    }
    h
}

/// Wortanfang (7 Buchstaben) plus alle Varianten mit 1 oder 2 gelöschten Buchstaben.
fn index_keys_for(word: &[char], out: &mut Vec<u32>) {
    let p: Vec<char> = word.iter().take(PREFIX).copied().collect();
    out.push(hash_chars(&p));
    let mut buf = Vec::with_capacity(PREFIX);
    for i in 0..p.len() {
        buf.clear();
        buf.extend(p.iter().enumerate().filter(|(k, _)| *k != i).map(|(_, c)| *c));
        out.push(hash_chars(&buf));
        for j in i + 1..p.len() {
            buf.clear();
            buf.extend(p.iter().enumerate().filter(|(k, _)| *k != i && *k != j).map(|(_, c)| *c));
            out.push(hash_chars(&buf));
        }
    }
}

fn read(p: &Path) -> Result<String, String> {
    std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))
}

/// Wörter, die nie angefasst werden: Zahlen, Abkürzungen in GROSS, Links, Mail, CamelCase …
pub fn should_skip(word: &str) -> bool {
    let chars: Vec<char> = word.chars().collect();
    if chars.len() < 2 {
        return true;
    }
    if chars.iter().any(|c| c.is_ascii_digit() || "@/\\_.:#&=+<>".contains(*c)) {
        return true;
    }
    let allowed = |c: &char| c.is_ascii_alphabetic() || "äöüÄÖÜß-'".contains(*c);
    if !chars.iter().all(allowed) {
        return true;
    }
    let upper = chars.iter().filter(|c| c.is_uppercase()).count();
    if upper >= 2 {
        return true; // ABC, iPhone, McDonald
    }
    if upper == 1 && !chars[0].is_uppercase() {
        return true; // eBay, iPad
    }
    false
}

pub fn uppercase_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

fn lowercase_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_lowercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Gewichteter Abstand zwischen getipptem Wort und Wörterbuch-Wort.
/// Typische Tippfehler (Nachbartaste, vertauscht, doppelt, Umlaut) kosten weniger.
/// Gibt None zurück, wenn der Abstand größer als `cutoff` ist.
pub fn weighted_distance(t: &[char], w: &[char], cutoff: f32) -> Option<f32> {
    let n = t.len();
    let m = w.len();
    if (n as isize - m as isize).unsigned_abs() as f32 * 0.4 > cutoff {
        return None;
    }
    let ins = |i: usize| -> f32 {
        // getippt: zusätzliches Zeichen t[i]
        let c = t[i];
        let prev = if i > 0 { Some(t[i - 1]) } else { None };
        let next = t.get(i + 1).copied();
        if prev == Some(c) || next == Some(c) {
            0.4
        } else if prev.is_some_and(|p| keyboard::neighbors(p, c))
            || next.is_some_and(|x| keyboard::neighbors(x, c))
        {
            0.5
        } else {
            1.0
        }
    };
    let del = |j: usize| -> f32 {
        // vergessen: Zeichen w[j]
        if j > 0 && (w[j - 1] == w[j] || (w[j - 1] == 'i' && w[j] == 'e')) {
            0.4 // Doppelbuchstabe ("komen") oder "ie" als "i" ("wider" statt "wieder")
        } else if j > 0 && w[j] == 'h' && "aeiou".contains(w[j - 1]) {
            0.5 // Dehnungs-h vergessen: "Far" statt "Fahr"
        } else if matches!(w[j], 'ä' | 'ö' | 'ü') {
            0.3 // Umlaut ganz vergessen: "fr" statt "für" (ü liegt weit weg von der Grundstellung)
        } else {
            0.8
        }
    };
    let sub = |a: char, b: char| -> f32 {
        if a == b {
            0.0
        } else if keyboard::umlaut_pair(a, b) {
            0.3
        } else if keyboard::neighbors(a, b) {
            0.5
        } else {
            1.0
        }
    };
    let cols = m + 1;
    // 3-Zeilen-DP statt voller Matrix: für Wörter < 64 Zeichen komplett auf dem Stack ohne Heap-Allokation.
    const STACK_MAX: usize = 64;
    if cols <= STACK_MAX {
        let mut prev2 = [0f32; STACK_MAX];
        let mut prev1 = [0f32; STACK_MAX];
        let mut curr = [0f32; STACK_MAX];
        for j in 1..=m {
            prev1[j] = prev1[j - 1] + del(j - 1);
        }
        for i in 1..=n {
            curr[0] = prev1[0] + ins(i - 1);
            let mut row_min = curr[0];
            for j in 1..=m {
                let mut v = (prev1[j] + ins(i - 1))
                    .min(curr[j - 1] + del(j - 1))
                    .min(prev1[j - 1] + sub(t[i - 1], w[j - 1]));
                if i > 1 && j > 1 && t[i - 1] == w[j - 2] && t[i - 2] == w[j - 1] && t[i - 1] != t[i - 2] {
                    v = v.min(prev2[j - 2] + 0.4); // vertauscht: häufigster Fehler
                }
                curr[j] = v;
                row_min = row_min.min(v);
            }
            if row_min > cutoff {
                return None;
            }
            prev2[..cols].copy_from_slice(&prev1[..cols]);
            prev1[..cols].copy_from_slice(&curr[..cols]);
        }
        let r = prev1[m];
        return if r <= cutoff { Some(r) } else { None };
    }
    let mut prev2 = vec![0f32; cols];
    let mut prev1 = vec![0f32; cols];
    let mut curr = vec![0f32; cols];
    for j in 1..=m {
        prev1[j] = prev1[j - 1] + del(j - 1);
    }
    for i in 1..=n {
        curr[0] = prev1[0] + ins(i - 1);
        let mut row_min = curr[0];
        for j in 1..=m {
            let mut v = (prev1[j] + ins(i - 1))
                .min(curr[j - 1] + del(j - 1))
                .min(prev1[j - 1] + sub(t[i - 1], w[j - 1]));
            if i > 1 && j > 1 && t[i - 1] == w[j - 2] && t[i - 2] == w[j - 1] && t[i - 1] != t[i - 2] {
                v = v.min(prev2[j - 2] + 0.4); // vertauscht: häufigster Fehler
            }
            curr[j] = v;
            row_min = row_min.min(v);
        }
        if row_min > cutoff {
            return None;
        }
        std::mem::swap(&mut prev2, &mut prev1);
        std::mem::swap(&mut prev1, &mut curr);
    }
    let r = prev1[m];
    if r <= cutoff { Some(r) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn c(s: &str) -> Vec<char> {
        s.chars().collect()
    }
    #[test]
    fn distances() {
        assert_eq!(weighted_distance(&c("udn"), &c("und"), 2.0), Some(0.4));
        assert_eq!(weighted_distance(&c("ubd"), &c("und"), 2.0), Some(0.5));
        assert_eq!(weighted_distance(&c("schon"), &c("schön"), 2.0), Some(0.3));
        assert_eq!(weighted_distance(&c("komen"), &c("kommen"), 2.0), Some(0.4));
        assert!(weighted_distance(&c("haus"), &c("gartenzwerg"), 2.0).is_none());
    }
    #[test]
    fn dropped_umlaut_is_cheap() {
        assert_eq!(weighted_distance(&c("fr"), &c("für"), 2.0), Some(0.3));
        assert_eq!(weighted_distance(&c("fur"), &c("für"), 2.0), Some(0.3));
    }

    #[test]
    fn umlaut_slip_in_german_sentence_is_fixed_at_once() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();

        for typed in ["fr", "fur", "fuer"] {
            assert_eq!(
                engine.check_word(typed, false, Some(Lang::De)),
                Verdict::AutoFix("für".into()),
                "{typed}"
            );
        }
        assert_eq!(engine.check_word("ueber", false, None), Verdict::AutoFix("über".into()));
        // "Fr" ist als Abkürzung gültig: höchstens ein Vorschlag, nie automatisch
        assert!(!matches!(engine.check_word("Fr", true, Some(Lang::De)), Verdict::AutoFix(_)));
        // Zweideutiges bleibt unangetastet: "gbe" meint eher "gebe" als "gäbe"
        assert!(!matches!(engine.check_word("gbe", false, Some(Lang::De)), Verdict::AutoFix(w) if w == "gäbe"));
    }

    #[test]
    fn umlaut_slip_needs_german_context_for_english_words() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();

        // "fur" ist ein englisches Wort: ohne deutschen Satz nie anfassen
        assert!(!matches!(engine.check_word("fur", false, Some(Lang::En)), Verdict::AutoFix(_)));
        assert!(!matches!(engine.check_word("fur", false, None), Verdict::AutoFix(_)));
        // gültige deutsche Wörter bleiben, auch wenn sie ohne Umlaut gleich aussehen
        assert_eq!(engine.check_word("schon", false, Some(Lang::De)), Verdict::Ok);
        // "mochte" ist gültiges Deutsch: höchstens ein Vorschlag ("möchte"), nie automatisch
        assert!(!matches!(engine.check_word("mochte", false, Some(Lang::De)), Verdict::AutoFix(_)));
    }

    #[test]
    fn single_letters_are_never_suggested() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();

        for typed in ["fr", "xq", "ud"] {
            let cands = engine.candidates(typed, false, Some(Lang::De));
            assert!(cands.iter().all(|c| c.word.chars().count() > 1), "{typed}: {cands:?}");
        }
    }

    #[test]
    fn skip() {
        assert!(should_skip("ABC"));
        assert!(should_skip("iPhone"));
        assert!(should_skip("a1b"));
        assert!(!should_skip("Haus"));
    }

    #[test]
    fn ambiguous_typo_is_suggested_instead_of_silently_changed() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();

        match engine.check_word("eonen", false, Some(Lang::De)) {
            Verdict::Suggest(words) => assert!(words.iter().any(|word| word == "einem")),
            other => panic!("ambiguous typo should remain a suggestion, got {other:?}"),
        }
    }

    #[test]
    fn uncertain_name_is_not_silently_replaced() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();

        assert!(!matches!(engine.check_word("Wigand", false, Some(Lang::De)), Verdict::AutoFix(_)));
    }

    #[test]
    fn clear_common_typo_still_autocorrects() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();

        assert_eq!(engine.check_word("hbae", false, Some(Lang::De)), Verdict::AutoFix("habe".into()));
    }

    #[test]
    fn tin_candidate_is_never_silently_autocorrected() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();

        match engine.check_word("tin", false, Some(Lang::De)) {
            Verdict::Suggest(words) => assert!(words.iter().any(|word| word == "tun")),
            other => panic!("German context should flag the foreign word for context review, got {other:?}"),
        }
        assert!(!matches!(engine.check_word("tin", false, Some(Lang::En)), Verdict::AutoFix(_)));
        assert!(!matches!(engine.check_word("tin", false, None), Verdict::AutoFix(_)));
        assert!(!matches!(engine.check_word("Tin", false, Some(Lang::De)), Verdict::AutoFix(_)));
    }

    #[test]
    fn valid_german_word_with_much_more_common_near_match_gets_context_candidates() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();

        match engine.check_word("wen", true, Some(Lang::De)) {
            Verdict::Suggest(words) => assert!(words.iter().any(|word| word == "wenn"), "{words:?}"),
            other => panic!("'wen' should be reviewed in sentence context, got {other:?}"),
        }
        assert_eq!(engine.check_word("wen", false, None), Verdict::Ok);
    }

    #[test]
    fn context_answer_corrects_all_four_words_in_the_reported_sentence() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();
        let words = ["wen", "es", "brennt", "soltest", "du", "so", "schenl", "wie", "möglich", "renen"]
            .map(String::from);

        assert_eq!(
            engine.apply_context_answer(&words, &[0, 3, 6, 9], "Wenn es brennt solltest du so schnell wie möglich rennen."),
            vec![(0, "Wenn".into()), (3, "solltest".into()), (6, "schnell".into()), (9, "rennen".into())]
        );
    }

    #[test]
    fn sentence_answer_can_correct_grammar_and_punctuation() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();

        assert!(engine.is_valid_in_lang("denn", false, Lang::De));
        assert!(engine.is_valid_in_lang("gesagt", false, Lang::De));
        assert!(engine.is_valid_in_lang("werden", false, Lang::De));

        assert_eq!(
            engine.apply_sentence_answer("Nachts ist kälter wie draußen.", "Nachts ist es kälter als draußen."),
            Some("Nachts ist es kälter als draußen.".into())
        );
        assert_eq!(
            engine.apply_sentence_answer("was soll den hier noch sagen.", "Was soll denn hier noch gesagt werden?"),
            Some("Was soll denn hier noch gesagt werden?".into())
        );
        assert_eq!(
            engine.apply_sentence_answer(
                "Wenn der Sommer kommt musst du so schnell wie möglich schwimmen.",
                "Wenn der Sommer kommt, musst du so schnell wie möglich schwimmen."
            ),
            Some("Wenn der Sommer kommt, musst du so schnell wie möglich schwimmen.".into())
        );
        assert_eq!(
            engine.apply_sentence_answer("hast du schon mal geschaut wie der Vogel fliegt?", "Hast du schon mal geschaut, wie der Vogel fliegt?"),
            Some("Hast du schon mal geschaut, wie der Vogel fliegt?".into())
        );
        assert_eq!(
            engine.apply_sentence_answer(
                "rad fahren ist auch eine schöne gegnd besonders wenn es regnet",
                "Radfahren ist auch eine schöne Gegend, besonders wenn es regnet."
            ),
            Some("Radfahren ist auch eine schöne Gegend, besonders wenn es regnet.".into())
        );
    }

    #[test]
    fn sentence_answer_accepts_multiple_small_corrections_from_typed_examples() {
        let engine =
            Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();

        assert_eq!(
            engine.apply_sentence_answer(
                "rad fahren ist auch ne schöne gegent.",
                "Radfahren ist auch eine schöne Gegend."
            ),
            Some("Radfahren ist auch eine schöne Gegend.".into())
        );
        assert_eq!(
            engine.apply_sentence_answer(
                "was würdest du mir empfehlen zu essen also i9ch ese meistens schweine braten mit sose.",
                "Was würdest du mir empfehlen zu essen? Also ich esse meistens Schweinebraten mit Soße."
            ),
            Some("Was würdest du mir empfehlen zu essen? Also ich esse meistens Schweinebraten mit Soße.".into())
        );
    }

    #[test]
    fn sentence_answer_can_join_zu_frieden_into_zufrieden() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();
        let sentence = "Ich glaube, besser wird es nicht. Ich sollte zu Frieden sein. Alles schön sauber korrigiert.";
        let corrected = "Ich glaube, besser wird es nicht. Ich sollte zufrieden sein. Alles schön sauber korrigiert.";

        assert_eq!(engine.apply_sentence_answer(sentence, corrected), Some(corrected.into()));
    }

    #[test]
    fn sentence_answer_corrects_repeated_du_and_wen_when_sequence() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();

        assert_eq!(
            engine.apply_sentence_answer("du kanst du wen du willst.", "Du kannst, wenn du willst."),
            Some("Du kannst, wenn du willst.".into())
        );
    }

    #[test]
    fn rejected_sentence_rewrite_can_fall_back_to_safe_word_corrections() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();
        let sentence = "rad fahren ist eine schöne gegent.";
        let words: Vec<String> = sentence.split_whitespace().map(String::from).collect();
        let flagged = [5];

        assert_eq!(
            engine.apply_sentence_answer(sentence, "Radfahren ist eine schöne Gelegenheit."),
            None
        );
        assert!(engine.sentence_context_flags(&words, Lang::De).contains(&5));
        let fixes = engine.apply_context_answer(&words, &flagged, "rad fahren ist eine schöne Gegend.");
        assert_eq!(fixes, vec![(5, "Gegend.".into())]);
        assert_eq!(join_context_fixes(&words, &fixes), Some("rad fahren ist eine schöne Gegend.".into()));
    }

    #[test]
    fn sentence_answer_rejects_meaning_changes_and_large_rewrites() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();

        assert_eq!(engine.apply_sentence_answer("Heute regnet es nicht.", "Heute regnet es."), None);
        assert_eq!(
            engine.apply_sentence_answer("Mein Vater und meine Mutter kommen heute leider nicht zum Treffen.", "Morgen findet das Treffen statt."),
            None
        );
        assert_eq!(
            engine.apply_sentence_answer("Mein Freund Wigand kommt heute.", "Mein Freund Wiegend kommt heute."),
            None
        );
        assert_eq!(
            engine.apply_sentence_answer("Wigand kommt heute.", "Wiegend kommt heute."),
            None
        );
    }

    #[test]
    fn context_answer_can_correct_foreign_valid_word_when_sentence_requires_it() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();
        let words = ["was", "würdest", "du", "noch", "tin"].map(String::from);

        assert_eq!(
            engine.apply_context_answer(&words, &[4], "was würdest du noch tun"),
            vec![(4, "tun".into())]
        );
    }

    #[test]
    fn partial_umlaut_slip_with_multiple_umlauts_matches() {
        assert_eq!(match_umlaut_slip("überprufung", "Überprüfung"), Some(false));
        assert_eq!(match_umlaut_slip("ueberpruefung", "Überprüfung"), Some(true));
        assert_eq!(match_umlaut_slip("überpruefung", "Überprüfung"), Some(true));
        assert_eq!(match_umlaut_slip("überprüfung", "Überprüfung"), None);
    }

    #[test]
    fn sentence_answer_protects_unknown_proper_noun_capitalization() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();

        assert_eq!(
            engine.apply_sentence_answer("Ich treffe Wigand heute.", "Ich treffe wigand heute."),
            None
        );
        assert_eq!(
            engine.apply_sentence_answer("hallo welt.", "Hallo Welt."),
            Some("Hallo Welt.".into())
        );
    }

    #[test]
    fn sentence_answer_fixes_two_error_unknown_typo_with_commas() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();

        assert_eq!(
            engine.apply_sentence_answer(
                "Guten Tag wer heute gekommen ist braucht nicht zu schajen.- er kann gleich an die Arbeit.",
                "Guten Tag, wer heute gekommen ist, braucht nicht zu schlafen – er kann gleich an die Arbeit."
            ),
            Some("Guten Tag, wer heute gekommen ist, braucht nicht zu schlafen – er kann gleich an die Arbeit.".into())
        );
    }

    #[test]
    fn sentence_answer_accepts_length_scaled_lowercase_typo_and_rejects_unrelated_word() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();

        assert_eq!(
            engine.apply_sentence_answer("Ich brauche eine neue tasstuar.", "Ich brauche eine neue Tastatur."),
            Some("Ich brauche eine neue Tastatur.".into())
        );
        assert_eq!(
            engine.apply_sentence_answer("Ich brauche eine neue tasstuar.", "Ich brauche eine neue Tätowierung."),
            None
        );
    }

    #[test]
    fn context_answer_scales_distance_for_longer_unknown_typos() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();
        let words = ["Ich", "brauche", "eine", "neue", "tasstuar."].map(String::from);

        assert_eq!(
            engine.apply_context_answer(&words, &[4], "Ich brauche eine neue Tastatur."),
            vec![(4, "Tastatur.".into())]
        );
        assert_eq!(
            engine.apply_context_answer(&words, &[4], "Ich brauche eine neue Tätowierung."),
            vec![]
        );
    }

    #[test]
    fn sentence_answer_accepts_compound_split() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();

        assert_eq!(
            engine.apply_sentence_answer("Das ist ein gutesbeispiel.", "Das ist ein gutes Beispiel."),
            Some("Das ist ein gutes Beispiel.".into())
        );
    }

    #[test]
    fn sentence_answer_accepts_german_capitalized_noun_typos_mid_sentence() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();

        assert_eq!(
            engine.apply_sentence_answer(
                "Ich habe ein Problme mit dem Compuer.",
                "Ich habe ein Problem mit dem Computer."
            ),
            Some("Ich habe ein Problem mit dem Computer.".into())
        );
    }

    #[test]
    fn sentence_answer_accepts_typo_at_sentence_start() {
        let engine = Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap();

        assert_eq!(
            engine.apply_sentence_answer("Hute regnet es.", "Heute regnet es."),
            Some("Heute regnet es.".into())
        );
        assert_eq!(
            engine.apply_sentence_answer("Das stimmt. Hute regnet es.", "Das stimmt. Heute regnet es."),
            Some("Das stimmt. Heute regnet es.".into())
        );
        assert_eq!(
            engine.apply_sentence_answer("That works. Tday it rains.", "That works. Today it rains."),
            Some("That works. Today it rains.".into())
        );
    }
}
