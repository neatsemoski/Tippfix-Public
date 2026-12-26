//! Was gerade getippt wird – unabhängig von Mac oder Windows.
//! Merkt sich nur den Text seit dem letzten Klick/Sprung, nur im Arbeitsspeicher.

use std::{collections::HashSet, time::Instant};
use tippfix_core::{should_skip, split_punct, uppercase_first, Engine, Verdict};

/// Längster Text, den wir uns merken. Danach wird vorne abgeschnitten.
const MAX_SCREEN: usize = 1500;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Key {
    Char(char),
    Space,
    Enter,
    Backspace,
    /// ⌘Z / Strg+Z
    Undo,
    /// Mausklick, Pfeiltaste, Tastenkürzel, App-Wechsel …: Position unbekannt
    Reset,
}

/// Änderung am Bildschirm: so viele Zeichen löschen, dann `text` tippen.
#[derive(Debug, Clone, PartialEq)]
pub struct Edit {
    pub backspaces: usize,
    pub text: String,
    /// danach Enter drücken (das Enter des Nutzers wurde zurückgehalten)
    pub then_enter: bool,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// Taste normal durchlassen
    Pass,
    /// Taste zurückhalten und stattdessen diese Änderung ausführen
    Swallow(Edit),
}

/// Unsicheres Wort, auf das die KI oder ⌥1–3 noch schauen kann.
#[derive(Debug, Clone)]
pub struct Pending {
    pub offset: usize,
    pub len: usize,
    pub suggestions: Vec<String>,
}

struct Change {
    offset: usize,
    before: Vec<char>,
    learn: Option<String>,
    reviewed_sentence: Option<(usize, String)>,
    pending_before: Vec<Pending>,
    sentence_start_before: usize,
    reviewed_sentences_before: HashSet<(usize, String)>,
}

/// Auftrag an die KI: dieser Satz, diese unsicheren Wörter.
#[derive(Debug, Clone)]
pub struct AiJob {
    pub generation: u64,
    pub words: Vec<String>,
    pub offsets: Vec<usize>,
    pub flagged: Vec<usize>,
    pub text: String,
    pub range_start: usize,
    pub range_len: usize,
    pub sentence_correction: bool,
}

pub struct Typer {
    screen: Vec<char>,
    sentence_start: usize,
    reviewed_sentences: HashSet<(usize, String)>,
    pending: Vec<Pending>,
    last_change: Option<Change>,
    /// erhöht sich bei jeder Änderung: alte KI-Antworten werden dann verworfen
    pub generation: u64,
    pub last_input: Instant,
    /// nach Enter beginnt ein neuer Satz; nach Mausklick wissen wir es nicht
    start_is_sentence: bool,
    /// Wörter, die per ⌘Z zurückgenommen wurden: kommen ins eigene Wörterbuch.
    pub learned: Vec<String>,
}

impl Default for Typer {
    fn default() -> Self {
        Typer {
            screen: Vec::new(),
            sentence_start: 0,
            reviewed_sentences: HashSet::new(),
            pending: Vec::new(),
            last_change: None,
            generation: 0,
            last_input: Instant::now(),
            start_is_sentence: true,
            learned: Vec::new(),
        }
    }
}

fn ends_sentence(c: char) -> bool {
    matches!(c, '.' | '!' | '?')
}

impl Typer {
    pub fn reset(&mut self, start_is_sentence: bool) {
        self.screen.clear();
        self.sentence_start = 0;
        self.reviewed_sentences.clear();
        self.pending.clear();
        self.last_change = None;
        self.generation += 1;
        self.start_is_sentence = start_is_sentence;
    }

    pub fn pending(&self) -> &[Pending] {
        &self.pending
    }

    /// Hält alle gemerkten Positionen innerhalb des Textes. Wird nach jeder Änderung aufgerufen,
    /// damit eine falsche Position nie zu einem Fehler beim Zugriff auf den Text führen kann.
    fn clamp(&mut self) {
        let n = self.screen.len();
        self.sentence_start = self.sentence_start.min(n);
        self.pending.retain(|p| p.offset.saturating_add(p.len) <= n);
    }

    /// Eine Taste verarbeiten. `engine` prüft das fertige Wort.
    pub fn feed(&mut self, key: Key, engine: &Engine) -> Outcome {
        let outcome = self.feed_inner(key, engine);
        self.clamp();
        outcome
    }

    fn feed_inner(&mut self, key: Key, engine: &Engine) -> Outcome {
        self.last_input = Instant::now();
        match key {
            Key::Reset => {
                self.reset(false);
                Outcome::Pass
            }
            Key::Char(c) => {
                self.last_change = None;
                self.generation += 1;
                self.screen.push(c);
                self.trim();
                Outcome::Pass
            }
            Key::Backspace => {
                self.last_change = None;
                self.generation += 1;
                if self.screen.pop().is_none() {
                    self.reset(false);
                } else {
                    let edited_at = self.screen.len();
                    if self.reviewed_sentences.iter().any(|(start, sentence)| edited_at < start + sentence.chars().count()) {
                        self.reviewed_sentences.clear();
                    }
                    let n = self.screen.len();
                    self.pending.retain(|p| p.offset + p.len <= n);
                    self.sentence_start = self.sentence_start.min(n);
                }
                Outcome::Pass
            }
            Key::Undo => {
                if let Some(ch) = self.last_change.take() {
                    if ch.offset > self.screen.len() {
                        // Der Text ist seit der Änderung kürzer geworden: wir wissen nicht mehr, was dasteht
                        self.reset(false);
                        return Outcome::Pass;
                    }
                    let backspaces = self.screen.len() - ch.offset;
                    self.screen.truncate(ch.offset);
                    self.screen.extend(&ch.before);
                    self.pending = ch.pending_before;
                    self.sentence_start = ch.sentence_start_before;
                    self.reviewed_sentences = ch.reviewed_sentences_before;
                    self.generation += 1;
                    if let Some(w) = ch.learn {
                        self.learned.push(w);
                    }
                    if let Some(sentence) = ch.reviewed_sentence {
                        let end = sentence.0 + sentence.1.chars().count();
                        self.pending.retain(|pending| pending.offset < sentence.0 || pending.offset >= end);
                        self.reviewed_sentences.insert(sentence);
                    }
                    Outcome::Swallow(Edit { backspaces, text: ch.before.iter().collect(), then_enter: false })
                } else {
                    // Undo der App selbst: wir wissen nicht mehr, was dasteht
                    self.reset(false);
                    Outcome::Pass
                }
            }
            Key::Space | Key::Enter => {
                let sep = if key == Key::Space { " " } else { "" };
                let out = self.finish_word(engine, sep, key == Key::Enter);
                if key == Key::Enter {
                    self.reset(true);
                }
                out
            }
        }
    }

    fn trim(&mut self) {
        if self.screen.len() > MAX_SCREEN {
            let cut = self.screen.len() - MAX_SCREEN / 2;
            self.screen.drain(..cut);
            self.sentence_start = self.sentence_start.saturating_sub(cut);
            self.reviewed_sentences = self
                .reviewed_sentences
                .drain()
                .filter_map(|(offset, sentence)| offset.checked_sub(cut).map(|new_offset| (new_offset, sentence)))
                .collect();
            self.pending.retain(|p| p.offset >= cut);
            for p in &mut self.pending {
                p.offset -= cut;
            }
            self.last_change = None;
        }
    }

    /// Wort vor dem Leerzeichen/Enter prüfen.
    fn finish_word(&mut self, engine: &Engine, sep: &str, enter: bool) -> Outcome {
        let token_start = self.screen.iter().rposition(|c| c.is_whitespace()).map(|i| i + 1).unwrap_or(0);
        let token: String = self.screen[token_start..].iter().collect();
        let (pre, core, post) = split_punct(&token);
        let core_offset = token_start + pre.chars().count();
        let core_len = core.chars().count();
        // Satzanfang?
        let before: Option<char> = self.screen[..token_start].iter().rev().find(|c| !c.is_whitespace()).copied();
        let sentence_start = match before {
            Some(c) => ends_sentence(c),
            None => self.start_is_sentence,
        };
        let lang = engine.guess_lang(
            self.screen[self.sentence_start.min(token_start)..token_start]
                .iter()
                .collect::<String>()
                .split_whitespace()
                .map(|w| split_punct(w).1)
                .collect::<Vec<_>>()
                .into_iter(),
        );
        let mut outcome = Outcome::Pass;
        if core_len > 0 {
            let needs_cap = sentence_start
                && !should_skip(core)
                && core.chars().next().is_some_and(char::is_lowercase);
            match engine.check_word(core, sentence_start, lang) {
                Verdict::AutoFix(fix) => {
                    let fix = if needs_cap { uppercase_first(&fix) } else { fix };
                    let new_token = format!("{pre}{fix}{post}");
                    let before_chars: Vec<char> = token.chars().chain(sep.chars()).collect();
                    self.screen.truncate(token_start);
                    self.screen.extend(new_token.chars());
                    self.last_change = Some(Change {
                        offset: token_start,
                        before: before_chars,
                        learn: Some(core.to_string()),
                        reviewed_sentence: None,
                        pending_before: self.pending.clone(),
                        sentence_start_before: self.sentence_start,
                        reviewed_sentences_before: self.reviewed_sentences.clone(),
                    });
                    self.generation += 1;
                    outcome = Outcome::Swallow(Edit {
                        backspaces: token.chars().count(),
                        text: format!("{new_token}{sep}"),
                        then_enter: enter,
                    });
                }
                Verdict::Suggest(s) => {
                    self.pending.push(Pending { offset: core_offset, len: core_len, suggestions: s });
                    self.last_change = None;
                }
                Verdict::Ok => {
                    if engine.is_unknown(core, sentence_start) {
                        self.pending.push(Pending { offset: core_offset, len: core_len, suggestions: vec![] });
                        self.last_change = None;
                    } else if needs_cap {
                        let cap = uppercase_first(core);
                        let new_token = format!("{pre}{cap}{post}");
                        let before_chars: Vec<char> = token.chars().chain(sep.chars()).collect();
                        self.screen.truncate(token_start);
                        self.screen.extend(new_token.chars());
                        self.last_change = Some(Change {
                            offset: token_start,
                            before: before_chars,
                            learn: None,
                            reviewed_sentence: None,
                            pending_before: self.pending.clone(),
                            sentence_start_before: self.sentence_start,
                            reviewed_sentences_before: self.reviewed_sentences.clone(),
                        });
                        self.generation += 1;
                        outcome = Outcome::Swallow(Edit {
                            backspaces: token.chars().count(),
                            text: format!("{new_token}{sep}"),
                            then_enter: enter,
                        });
                    } else {
                        self.last_change = None;
                    }
                }
            }
        }
        self.screen.extend(sep.chars());
        if post.chars().any(ends_sentence) {
            self.sentence_start = self.screen.len();
        }
        self.trim();
        outcome
    }

    /// Gibt es unsichere Wörter, über die die KI entscheiden soll?
    pub fn ai_job(&self, engine: &Engine) -> Option<AiJob> {
        if let Some(job) = self.completed_sentence_job() {
            if self.pending.first().is_none_or(|pending| pending.offset >= job.range_start) {
                return Some(job);
            }
        }
        let Some(first) = self.pending.first() else {
            return None;
        };
        // Satzanfang vor dem ersten unsicheren Wort suchen
        let mut start = first.offset.min(self.screen.len());
        while start > 0 {
            let c = self.screen[start - 1];
            if c == ' ' && start >= 2 && ends_sentence(self.screen[start - 2]) {
                break;
            }
            start -= 1;
        }
        let mut words = Vec::new();
        let mut offsets = Vec::new();
        let mut i = start;
        while i < self.screen.len() {
            if self.screen[i].is_whitespace() {
                i += 1;
                continue;
            }
            let s = i;
            while i < self.screen.len() && !self.screen[i].is_whitespace() {
                i += 1;
            }
            offsets.push(s);
            words.push(self.screen[s..i].iter().collect::<String>());
        }
        let mut flagged: Vec<usize> = self
            .pending
            .iter()
            .filter_map(|p| offsets.iter().rposition(|&o| o <= p.offset))
            .collect();
        if words.len() > 60 {
            return None;
        }
        let lang = engine.guess_lang(
            words.iter().enumerate().filter(|(i, _)| !flagged.contains(i)).map(|(_, word)| split_punct(word).1),
        );
        if let Some(lang) = lang {
            for (i, word) in words.iter().enumerate() {
                if flagged.contains(&i) {
                    continue;
                }
                let core = split_punct(word).1;
                let sentence_start = i == 0 || words[..i].iter().rev().find(|w| !split_punct(w).1.is_empty()).is_some_and(|w| w.ends_with(['.', '!', '?']));
                if matches!(engine.check_word(core, sentence_start, Some(lang)), Verdict::Suggest(_)) {
                    flagged.push(i);
                }
            }
        }
        flagged.sort_unstable();
        flagged.dedup();
        let text = self.screen[start..].iter().collect();
        Some(AiJob {
            generation: self.generation,
            words,
            offsets,
            flagged,
            text,
            range_start: start,
            range_len: self.screen.len() - start,
            sentence_correction: false,
        })
    }

    fn completed_sentence_job(&self) -> Option<AiJob> {
        let mut start = 0;
        let mut i = 0;
        while i < self.screen.len() {
            if !ends_sentence(self.screen[i]) {
                i += 1;
                continue;
            }
            let mut end = i + 1;
            while end < self.screen.len() && ends_sentence(self.screen[end]) {
                end += 1;
            }
            if end < self.screen.len() && !self.screen[end].is_whitespace() {
                i = end;
                continue;
            }
            while start < i && self.screen[start].is_whitespace() {
                start += 1;
            }
            let text: String = self.screen[start..end].iter().collect();
            let already_reviewed = self.reviewed_sentences.contains(&(start, text.clone()));
            let words: Vec<String> = text.split_whitespace().map(String::from).collect();
            if !already_reviewed && !words.is_empty() && words.len() <= 60 {
                return Some(AiJob {
                    generation: self.generation,
                    words,
                    offsets: Vec::new(),
                    flagged: Vec::new(),
                    text,
                    range_start: start,
                    range_len: end - start,
                    sentence_correction: true,
                });
            }
            start = end;
            i = end;
        }
        None
    }

    /// KI-Ergebnis übernehmen – nur wenn seitdem nichts getippt wurde.
    pub fn apply_ai(&mut self, job: &AiJob, fixes: &[(usize, String)]) -> Option<Edit> {
        if job.generation != self.generation {
            return None;
        }
        // alle unsicheren Wörter des Auftrags sind erledigt (geändert oder bestätigt)
        let first_job_offset = job.offsets.first().copied().unwrap_or(0);
        self.pending.retain(|p| p.offset < first_job_offset);
        if fixes.is_empty() {
            self.generation += 1;
            return None;
        }
        let mut repl: Vec<(usize, usize, Vec<char>)> = fixes
            .iter()
            .filter_map(|(wi, new)| {
                Some((*job.offsets.get(*wi)?, job.words.get(*wi)?.chars().count(), new.chars().collect()))
            })
            .collect();
        repl.sort_by_key(|r| r.0);
        let edit = self.replace_ranges(&repl, None);
        self.clamp();
        edit
    }

    pub fn apply_sentence_ai(&mut self, job: &AiJob, corrected: &str) -> Option<Edit> {
        if job.generation != self.generation || !job.sentence_correction {
            return None;
        }
        let end = job.range_start.checked_add(job.range_len)?;
        if end > self.screen.len() || self.screen[job.range_start..end].iter().collect::<String>() != job.text {
            return None;
        }
        let replacement = corrected.trim();
        if replacement.is_empty() || replacement == job.text {
            return None;
        }
        let replacement: Vec<char> = replacement.chars().collect();
        let new_end = job.range_start + replacement.len();
        let edit = self.replace_ranges(&[(job.range_start, job.range_len, replacement.clone())], None)?;
        self.pending.retain(|p| p.offset < job.range_start || p.offset >= end);
        if new_end >= end {
            let delta = new_end - end;
            for pending in &mut self.pending {
                if pending.offset >= end {
                    pending.offset += delta;
                }
            }
            if self.sentence_start >= end {
                self.sentence_start += delta;
            }
        } else {
            let delta = end - new_end;
            for pending in &mut self.pending {
                if pending.offset >= end {
                    pending.offset -= delta;
                }
            }
            if self.sentence_start >= end {
                self.sentence_start -= delta;
            } else if self.sentence_start > job.range_start {
                self.sentence_start = new_end;
            }
        }
        let replacement_text: String = replacement.iter().collect();
        let mut reviewed = HashSet::new();
        for (offset, sentence) in self.reviewed_sentences.drain() {
            if offset >= end {
                let new_offset = if new_end >= end { offset + (new_end - end) } else { offset - (end - new_end) };
                reviewed.insert((new_offset, sentence));
            } else if offset < job.range_start {
                reviewed.insert((offset, sentence));
            }
        }
        reviewed.insert((job.range_start, replacement_text.clone()));
        self.reviewed_sentences = reviewed;
        if let Some(change) = &mut self.last_change {
            change.reviewed_sentence = Some((job.range_start, job.text.clone()));
        }
        self.clamp();
        Some(edit)
    }

    pub fn mark_sentence_reviewed(&mut self, job: &AiJob) {
        if job.generation != self.generation || !job.sentence_correction {
            return;
        }
        let Some(end) = job.range_start.checked_add(job.range_len) else {
            return;
        };
        if end > self.screen.len() || self.screen[job.range_start..end].iter().collect::<String>() != job.text {
            return;
        }
        self.pending.retain(|pending| pending.offset < job.range_start || pending.offset >= end);
        self.reviewed_sentences.insert((job.range_start, job.text.clone()));
        self.generation += 1;
    }

    /// ⌥1–3: Vorschlag für das letzte unsichere Wort übernehmen.
    pub fn apply_suggestion(&mut self, n: usize) -> Option<Edit> {
        let p = self.pending.last()?.clone();
        let s = p.suggestions.get(n)?.clone();
        self.pending.pop();
        let typed: String = self.screen.get(p.offset..p.offset.checked_add(p.len)?)?.iter().collect();
        let edit = self.replace_ranges(&[(p.offset, p.len, s.chars().collect())], Some(typed));
        self.clamp();
        edit
    }

    fn replace_ranges(&mut self, repl: &[(usize, usize, Vec<char>)], learn: Option<String>) -> Option<Edit> {
        let from = repl.first()?.0;
        if from > self.screen.len() {
            return None;
        }
        let mut new_tail: Vec<char> = Vec::new();
        let mut pos = from;
        for (off, len, new) in repl {
            if *off < pos || off + len > self.screen.len() {
                return None;
            }
            new_tail.extend(&self.screen[pos..*off]);
            new_tail.extend(new);
            pos = off + len;
        }
        new_tail.extend(&self.screen[pos..]);
        let before: Vec<char> = self.screen[from..].to_vec();
        // Gemeinsamen unveränderten Präfix nicht löschen und neu tippen:
        // deutlich weniger Backspaces, kein Flackern und stabiler in Electron/Browser-Feldern.
        let common = before.iter().zip(&new_tail).take_while(|(a, b)| a == b).count();
        let actual_from = from + common;
        let actual_before: Vec<char> = before[common..].to_vec();
        let actual_new: Vec<char> = new_tail[common..].to_vec();
        if actual_before.is_empty() && actual_new.is_empty() {
            return None;
        }
        let backspaces = self.screen.len() - actual_from;
        self.screen.truncate(actual_from);
        self.screen.extend(&actual_new);
        self.last_change = Some(Change {
            offset: actual_from,
            before: actual_before,
            learn,
            reviewed_sentence: None,
            pending_before: self.pending.clone(),
            sentence_start_before: self.sentence_start,
            reviewed_sentences_before: self.reviewed_sentences.clone(),
        });
        self.generation += 1;
        Some(Edit { backspaces, text: actual_new.into_iter().collect(), then_enter: false })
    }

    /// Text des aktuellen Satzes (für Umformulieren ohne Markierung).
    /// Alles hier rechnet mit Zeichen-Positionen, nie mit Byte-Positionen: Umlaute und Emojis
    /// sind in UTF-8 mehrere Bytes lang und dürfen nie mittendrin geschnitten werden.
    pub fn current_sentence(&self) -> Option<(usize, String)> {
        let len = self.screen.len();
        let from = self.sentence_start.min(len);
        let current: String = self.screen[from..].iter().collect();
        if !current.trim().is_empty() {
            return Some((len - from, current));
        }
        // Gerade erst Satzende getippt: den letzten Satz nehmen.
        let mut end = len;
        while end > 0 && self.screen[end - 1].is_whitespace() {
            end -= 1;
        }
        // Am Ende stehen Satzzeichen, Anführungszeichen, Klammern oder Emojis, die noch zum Satz gehören:
        // davor nach dem Ende des vorigen Satzes suchen.
        let mut search_end = end;
        while search_end > 0 && !self.screen[search_end - 1].is_alphanumeric() {
            search_end -= 1;
        }
        let start = self.screen[..search_end].iter().rposition(|&c| ends_sentence(c)).map_or(0, |i| i + 1);
        let sentence: String = self.screen[start..].iter().collect();
        (!sentence.trim().is_empty()).then_some((len - start, sentence))
    }

    /// Nach dem Umformulieren: der neue Text steht jetzt da.
    pub fn replaced_tail(&mut self, removed: usize, new_text: &str) {
        let keep = self.screen.len().saturating_sub(removed);
        self.screen.truncate(keep);
        self.screen.extend(new_text.chars());
        self.pending.retain(|p| p.offset + p.len <= keep);
        self.reviewed_sentences.clear();
        self.last_change = None;
        self.generation += 1;
        self.clamp();
    }

    #[cfg(test)]
    pub fn screen_text(&self) -> String {
        self.screen.iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::OnceLock;

    fn engine() -> &'static Engine {
        static E: OnceLock<Engine> = OnceLock::new();
        E.get_or_init(|| Engine::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))).unwrap())
    }

    fn type_str(t: &mut Typer, s: &str) -> Vec<Outcome> {
        s.chars()
            .map(|c| match c {
                ' ' => t.feed(Key::Space, engine()),
                '\n' => t.feed(Key::Enter, engine()),
                c => t.feed(Key::Char(c), engine()),
            })
            .collect()
    }

    #[test]
    fn fixes_on_space() {
        let mut t = Typer::default();
        let out = type_str(&mut t, "Ich hbae ");
        assert_eq!(
            out.last().unwrap(),
            &Outcome::Swallow(Edit { backspaces: 4, text: "habe ".into(), then_enter: false })
        );
        assert_eq!(t.screen_text(), "Ich habe ");
    }

    #[test]
    fn missing_umlaut_is_fixed_from_sentence_context() {
        for (typed, expected) in [
            ("Danke fr deine Hilfe ", "Danke für deine Hilfe "),
            ("Das habe ich fr dich gemacht ", "Das habe ich für dich gemacht "),
            ("Ich habe keine Zeit fur dich ", "Ich habe keine Zeit für dich "),
            ("Das ist fuer mich wichtig ", "Das ist für mich wichtig "),
        ] {
            let mut t = Typer::default();
            type_str(&mut t, typed);
            assert_eq!(t.screen_text(), expected);
        }
    }

    #[test]
    fn missing_umlaut_fix_can_be_undone_and_is_learned() {
        let mut t = Typer::default();
        type_str(&mut t, "Das ist fr ");
        assert_eq!(t.screen_text(), "Das ist für ");
        let out = t.feed(Key::Undo, engine());
        assert_eq!(out, Outcome::Swallow(Edit { backspaces: 4, text: "fr ".into(), then_enter: false }));
        assert_eq!(t.screen_text(), "Das ist fr ");
        assert_eq!(t.learned, vec!["fr".to_string()]);
    }

    #[test]
    fn english_sentence_keeps_its_words() {
        let mut t = Typer::default();
        type_str(&mut t, "This is fur and tin for you ");
        assert_eq!(t.screen_text(), "This is fur and tin for you ");
    }

    // --- Regressionstests: diese drei Abläufe haben die App zum Absturz gebracht ---

    #[test]
    fn crash_backspace_into_previous_sentence_then_finish_word() {
        let mut t = Typer::default();
        type_str(&mut t, "Hallo Welt. ");
        // Leerzeichen und Punkt löschen: der Satzanfang liegt jetzt hinter dem Anfang des letzten Wortes
        t.feed(Key::Backspace, engine());
        t.feed(Key::Backspace, engine());
        type_str(&mut t, " und mehr ");
        assert_eq!(t.screen_text(), "Hallo Welt und mehr ");
    }

    #[test]
    fn crash_sentence_position_after_a_shorter_replacement() {
        let mut t = Typer::default();
        type_str(&mut t, "Mein Vater kommt heute und bringt viele Geschenke für alle mit. ");
        let job = t.ai_job(engine()).expect("job");
        assert!(job.sentence_correction);
        t.apply_sentence_ai(&job, "Er kommt.");
        // darf nicht abstürzen, auch wenn der Text kürzer geworden ist
        let (removed, text) = t.current_sentence().expect("sentence");
        assert_eq!(removed, text.chars().count());
        type_str(&mut t, "Noch ein Satz ");
        assert!(t.current_sentence().is_some());
    }

    #[test]
    fn crash_last_sentence_ending_in_a_multibyte_character() {
        // Der Text endet mit einem Anführungszeichen (3 Bytes lang): früher wurde er mitten im Zeichen geschnitten
        let mut t = Typer::default();
        type_str(&mut t, "Das ist toll. „Hallo.“ ");
        let (removed, text) = t.current_sentence().expect("sentence");
        assert_eq!(text.trim(), "„Hallo.“");
        assert_eq!(removed, text.chars().count());

        for ending in ["schön 😀. ", "größer!!! ", "fünf (ä) ", "Zeit… "] {
            let mut t = Typer::default();
            type_str(&mut t, &format!("Ein Satz. Der nächste Satz ist {ending}"));
            assert!(t.current_sentence().is_some(), "{ending}");
        }
    }

    #[test]
    fn positions_never_point_outside_the_text() {
        let mut t = Typer::default();
        type_str(&mut t, "Wir gehen frh nach Hause. Das wr schön. ");
        // KI-Antworten, die den Text drastisch kürzen oder verändern, dürfen nie zu ungültigen Positionen führen
        while let Some(job) = t.ai_job(engine()) {
            let before = t.generation;
            let edit = if job.sentence_correction {
                t.apply_sentence_ai(&job, "Ok.")
            } else {
                t.apply_ai(&job, &job.flagged.iter().map(|&i| (i, "x".to_string())).collect::<Vec<_>>())
            };
            if edit.is_none() {
                t.mark_sentence_reviewed(&job);
                if t.generation == before {
                    break;
                }
            }
            assert!(t.current_sentence().is_some() || t.screen_text().trim().is_empty());
        }
        let _ = t.apply_suggestion(0);
        let _ = t.feed(Key::Undo, engine());
        type_str(&mut t, "weiter ");
    }

    #[test]
    fn undo_restores_and_learns() {
        let mut t = Typer::default();
        type_str(&mut t, "Ich hbae ");
        let out = t.feed(Key::Undo, engine());
        assert_eq!(out, Outcome::Swallow(Edit { backspaces: 5, text: "hbae ".into(), then_enter: false }));
        assert_eq!(t.screen_text(), "Ich hbae ");
        assert_eq!(t.learned, vec!["hbae".to_string()]);
    }

    #[test]
    fn keeps_punctuation() {
        let mut t = Typer::default();
        let out = type_str(&mut t, "Das ist schön, nciht? ");
        assert!(out.contains(&Outcome::Swallow(Edit { backspaces: 6, text: "nicht? ".into(), then_enter: false })));
        assert_eq!(t.screen_text(), "Das ist schön, nicht? ");
    }

    #[test]
    fn enter_fix_then_enter() {
        let mut t = Typer::default();
        let out = type_str(&mut t, "bis mrogen\n");
        assert_eq!(
            out.last().unwrap(),
            &Outcome::Swallow(Edit { backspaces: 6, text: "morgen".into(), then_enter: true })
        );
    }

    #[test]
    fn leaves_urls_and_names() {
        let mut t = Typer::default();
        let out = type_str(&mut t, "Siehe www.beispiel.de und frag Kowalski ");
        assert!(out.iter().all(|o| *o == Outcome::Pass), "{out:?}");
    }

    #[test]
    fn capitalizes_sentence_start_immediately_and_undo_does_not_learn() {
        let mut t = Typer::default();
        type_str(&mut t, "schon gut. mach weiter ");
        assert_eq!(t.screen_text(), "Schon gut. Mach weiter ");

        // Nach Enter sofort wieder groß, auch bei Tippfehler am Satzanfang
        type_str(&mut t, "\nhbae ");
        assert_eq!(t.screen_text(), "Habe ");

        // Rückgängig auf reine Großschreibung darf das Wort nicht als eigenes Wort lernen
        let mut t2 = Typer::default();
        type_str(&mut t2, "schon ");
        assert_eq!(t2.screen_text(), "Schon ");
        t2.feed(Key::Undo, engine());
        assert_eq!(t2.screen_text(), "schon ");
        assert!(t2.learned.is_empty());

        // URLs / CamelCase am Satzanfang bleiben unangetastet
        let mut t3 = Typer::default();
        type_str(&mut t3, "www.beispiel.de ");
        assert_eq!(t3.screen_text(), "www.beispiel.de ");
    }

    #[test]
    fn ai_job_and_apply() {
        let mut t = Typer::default();
        type_str(&mut t, "Wir sehen uns dsa naechste mal ");
        let job = t.ai_job(engine()).expect("job");
        assert!(!job.flagged.is_empty());
        let wi = job.words.iter().position(|w| w == "dsa").unwrap();
        let edit = t.apply_ai(&job, &[(wi, "das".into())]).unwrap();
        assert!(t.screen_text().contains("uns das "));
        assert_eq!(edit.text.chars().count(), edit.backspaces);
    }

    #[test]
    fn german_sentence_flags_valid_and_unknown_typos_for_context_review() {
        let mut t = Typer::default();
        type_str(&mut t, "wen es brennt soltest du so schenl wie möglich renen ");

        let job = t.ai_job(engine()).expect("sentence errors should be sent for context review");
        let wen_index = job.words.iter().position(|word| word == "Wen").expect("Wen in context");
        assert!(job.flagged.contains(&wen_index));
    }

    #[test]
    fn completed_sentence_without_typo_gets_grammar_review() {
        let mut t = Typer::default();
        type_str(&mut t, "Mein Vater kommt heute. ");
        assert!(t.pending().is_empty());

        let job = t.ai_job(engine()).expect("completed sentence should get grammar review");
        assert!(job.sentence_correction);
        assert_eq!(job.text, "Mein Vater kommt heute.");

        t.mark_sentence_reviewed(&job);
        assert!(t.ai_job(engine()).is_none());
    }

    #[test]
    fn completed_sentence_with_missing_comma_gets_full_sentence_correction() {
        let mut t = Typer::default();
        type_str(&mut t, "Wenn der Sommer kommt musst du so schnell wie möglich schwimmen. ");

        let job = t.ai_job(engine()).expect("completed sentence should get grammar review");
        assert!(job.sentence_correction);
        assert_eq!(job.text, "Wenn der Sommer kommt musst du so schnell wie möglich schwimmen.");
        t.apply_sentence_ai(&job, "Wenn der Sommer kommt, musst du so schnell wie möglich schwimmen.").unwrap();
        assert_eq!(t.screen_text(), "Wenn der Sommer kommt, musst du so schnell wie möglich schwimmen. ");
    }

    #[test]
    fn completed_sentence_with_valid_word_confusion_gets_grammar_review() {
        let mut t = Typer::default();
        type_str(&mut t, "Nachts ist kälter wie draußen. ");

        let job = t.ai_job(engine()).expect("valid-word confusion should get sentence review");
        assert!(job.sentence_correction);
        assert_eq!(job.text, "Nachts ist kälter wie draußen.");
    }

    #[test]
    fn grammar_review_advances_through_completed_sentences() {
        let mut t = Typer::default();
        type_str(&mut t, "Mein Vater kommt heute. Nachts ist kälter wie draußen. ");

        let first = t.ai_job(engine()).expect("first completed sentence");
        assert_eq!(first.text, "Mein Vater kommt heute.");
        t.mark_sentence_reviewed(&first);

        let second = t.ai_job(engine()).expect("second completed sentence");
        assert_eq!(second.text, "Nachts ist kälter wie draußen.");
    }

    #[test]
    fn grammar_correction_shifts_later_sentence_offsets_safely() {
        let mut t = Typer::default();
        type_str(&mut t, "Wenn der Sommer kommt musst du schwimmen. Nachts ist kälter wie draußen. ");

        let first = t.ai_job(engine()).expect("first completed sentence");
        t.apply_sentence_ai(&first, "Wenn der Sommer kommt, musst du schwimmen.").unwrap();
        let second = t.ai_job(engine()).expect("next sentence after first edit");
        assert_eq!(second.text, "Nachts ist kälter wie draußen.");
        t.apply_sentence_ai(&second, "Nachts ist es kälter als draußen.").unwrap();
        assert_eq!(
            t.screen_text(),
            "Wenn der Sommer kommt, musst du schwimmen. Nachts ist es kälter als draußen. "
        );
    }

    #[test]
    fn grammar_sentence_undo_does_not_immediately_reapply() {
        let mut t = Typer::default();
        type_str(&mut t, "Wenn der Sommer kommt musst du schwimmen. ");
        let job = t.ai_job(engine()).expect("completed sentence");
        t.apply_sentence_ai(&job, "Wenn der Sommer kommt, musst du schwimmen.").unwrap();
        assert_eq!(t.screen_text(), "Wenn der Sommer kommt, musst du schwimmen. ");

        t.feed(Key::Undo, engine());
        assert_eq!(t.screen_text(), "Wenn der Sommer kommt musst du schwimmen. ");
        assert!(t.ai_job(engine()).is_none());
    }

    #[test]
    fn incomplete_sentence_without_typo_is_not_sent_for_grammar_review() {
        let mut t = Typer::default();
        type_str(&mut t, "Mein Vater kommt heute ");
        assert!(t.ai_job(engine()).is_none());
    }

    #[test]
    fn trim_preserves_reviewed_sentences_in_retained_half() {
        let mut t = Typer::default();
        // Mehr als MAX_SCREEN (1500) Zeichen füllen und Sätze als geprüft markieren
        for _ in 0..45 {
            type_str(&mut t, "Das ist ein kurzer Satz. ");
            while let Some(job) = t.ai_job(engine()) {
                t.mark_sentence_reviewed(&job);
            }
        }
        // Nach Trim dürfen bereits geprüfte Sätze im behaltenen Teil nicht erneut als Job auftauchen
        type_str(&mut t, "Noch ein letzter Satz. ");
        let job = t.ai_job(engine()).expect("only newest sentence should need review");
        assert_eq!(job.text, "Noch ein letzter Satz.");
        t.mark_sentence_reviewed(&job);
        assert!(t.ai_job(engine()).is_none());
    }

    #[test]
    fn sentence_ai_only_deletes_from_first_changed_character() {
        let mut t = Typer::default();
        type_str(&mut t, "Ich versuche jetzt was zu schreiben ich hoffe es klappt. ");
        let job = t.ai_job(engine()).expect("completed sentence");
        let edit = t
            .apply_sentence_ai(&job, "Ich versuche jetzt was zu schreiben, ich hoffe, es klappt.")
            .expect("edit");
        // Die ersten 35 Zeichen ("Ich versuche jetzt was zu schreiben") bleiben unangetastet
        assert_eq!(edit.backspaces, 22);
        assert_eq!(edit.text, ", ich hoffe, es klappt. ");
        assert_eq!(t.screen_text(), "Ich versuche jetzt was zu schreiben, ich hoffe, es klappt. ");
    }
}
