//! Tippfix: korrigiert Tippfehler beim Tippen, überall. Läuft komplett lokal.
//! Was getippt wird, bleibt nur im Arbeitsspeicher und wird nirgends gespeichert oder verschickt.
// Windows: kein Konsolenfenster hinter der App (nur in der fertigen Version)
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod keys;
mod llm_server;
mod log;
#[cfg(target_os = "macos")]
mod mac;
mod settings;
mod typing;
#[cfg(target_os = "windows")]
mod win;

#[cfg(target_os = "macos")]
use mac as os;
#[cfg(target_os = "windows")]
use win as os;

use settings::{RewriteMode, Settings};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};
use tippfix_core::{llm::Llm, Engine};
use keys::Kind;
use typing::{Edit, Key, Outcome, Typer};

/// Sperre öffnen, auch wenn ein anderer Thread dabei abgestürzt ist. Sonst würde ein einziger Fehler
/// in einem Thread bei der nächsten Taste die ganze App beenden.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn read<T>(l: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(PoisonError::into_inner)
}

fn write<T>(l: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    l.write().unwrap_or_else(PoisonError::into_inner)
}

struct Shared {
    typer: Mutex<Typer>,
    engine: RwLock<Engine>,
    settings: Mutex<Settings>,
    front_app: Mutex<String>,
    /// letzte App, die nicht Tippfix ist (für „Aktuelle App ausnehmen“)
    last_other_app: Mutex<String>,
    llm: OnceLock<Llm>,
    llm_state: Mutex<String>,
    busy: AtomicBool,
    shutting_down: AtomicBool,
    ai_tried: AtomicU64,
    tap_ok: AtomicBool,
    rewrite_tx: Mutex<Option<mpsc::Sender<()>>>,
}

struct BusyGuard<'a>(&'a AtomicBool);

impl<'a> BusyGuard<'a> {
    fn try_acquire(flag: &'a AtomicBool) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| BusyGuard(flag))
    }
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn perform(edit: &Edit) {
    os::backspaces(edit.backspaces);
    os::type_text(&edit.text);
    if edit.then_enter {
        os::tap_key(os::KEY_RETURN);
    }
}

/// Prüft Pause, ausgenommene Apps und Passwortfelder (ohne `busy`, für laufende eigene Aktionen).
fn blocked_context(sh: &Shared) -> bool {
    let (paused, excluded) = {
        let s = lock(&sh.settings);
        let front = lock(&sh.front_app);
        (s.paused, s.is_excluded(&front))
    };
    paused || excluded || os::secure_input()
}

fn blocked(sh: &Shared) -> bool {
    blocked_context(sh) || sh.busy.load(Ordering::SeqCst)
}

/// Wird für jede Taste aufgerufen. Muss schnell sein.
fn on_key(sh: &Shared, k: os::KeyEvent) -> os::TapAnswer {
    use os::TapAnswer::{Drop, Keep};
    if blocked(sh) {
        lock(&sh.typer).reset(false);
        return Keep;
    }
    // ⌥⌘J (Mac) bzw. Strg+Alt+J (Windows): Umformulieren (nur wenn nicht pausiert/ausgenommen/Passwortfeld)
    if k.cmd && k.alt && !k.ctrl && k.kind == Kind::J {
        if let Some(tx) = lock(&sh.rewrite_tx).as_ref() {
            let _ = tx.send(());
        }
        return Drop;
    }
    let mut typer = lock(&sh.typer);
    // ⌥1–3 (Mac) bzw. Alt+1–3 (Windows): Vorschlag übernehmen, nur wenn gerade einer angezeigt wird
    if let Kind::Digit(d) = k.kind
        && k.alt
        && !k.cmd
        && !k.ctrl
        && !show_suggestions(sh, &typer).is_empty()
        && let Some(edit) = typer.apply_suggestion(usize::from(d) - 1)
    {
        perform(&edit);
        return Drop;
    }
    let keys: Vec<Key> = if k.cmd || k.ctrl {
        // ⌘Z bzw. Strg+Z: Korrektur zurücknehmen. Jede andere Kombination: Schreibposition unbekannt.
        if k.cmd && !k.ctrl && !k.alt && !k.shift && k.kind == Kind::Z { vec![Key::Undo] } else { vec![Key::Reset] }
    } else {
        match k.kind {
            // ⌥⌫ löscht auf dem Mac ein ganzes Wort (unter Windows oft Undo): Position danach unbekannt
            Kind::Backspace if k.alt => vec![Key::Reset],
            Kind::Backspace => vec![Key::Backspace],
            Kind::Enter => vec![Key::Enter],
            // ⌥Space erzeugt ein geschütztes Leerzeichen: nicht als normales Wortende behandeln
            Kind::Space if k.alt => vec![Key::Reset],
            Kind::Space => vec![Key::Space],
            Kind::Navigation => vec![Key::Reset],
            Kind::Escape => return Keep,
            _ => {
                if k.text.is_empty() {
                    return Keep;
                }
                if k.text.chars().any(|c| c.is_control()) {
                    vec![Key::Reset]
                } else {
                    k.text.chars().map(|c| if c == ' ' { Key::Space } else { Key::Char(c) }).collect()
                }
            }
        }
    };
    let engine = read(&sh.engine);
    let mut answer = Keep;
    for key in keys {
        if let Outcome::Swallow(edit) = typer.feed(key, &engine) {
            perform(&edit);
            answer = Drop;
        }
    }
    answer
}

/// Vorschläge, die oben in der Menüleiste stehen (nur wenn die KI sie nicht übernimmt).
fn show_suggestions(sh: &Shared, typer: &Typer) -> Vec<String> {
    let ai_on = lock(&sh.settings).ai_fix && sh.llm.get().is_some();
    if ai_on {
        return vec![];
    }
    typer.pending().last().map(|p| p.suggestions.clone()).unwrap_or_default()
}

/// Hintergrund-Thread 1 (schnell, blockiert nie auf KI):
/// beobachtet aktive App, speichert gelernte Wörter und lädt `eigene-woerter.txt` bei externer Änderung neu.
fn monitor_worker(sh: &'static Shared) {
    let mut last_words_mtime = std::fs::metadata(settings::user_words_file())
        .and_then(|m| m.modified())
        .ok();
    loop {
        std::thread::sleep(Duration::from_millis(250));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            monitor_tick(sh, &mut last_words_mtime);
        }));
    }
}

fn monitor_tick(sh: &'static Shared, last_words_mtime: &mut Option<std::time::SystemTime>) {
    let front = os::frontmost_bundle_id();
    let mut cur = lock(&sh.front_app);
    if *cur != front {
        *cur = front.clone();
        drop(cur);
        // Nur zurücksetzen, wenn der Nutzer nicht gerade in den letzten 400 ms schon im neuen Fenster
        // losgetippt hat (sonst löscht der Polling-Thread die ersten 1–3 Zeichen aus Typer -> "GGuten").
        let mut t = lock(&sh.typer);
        if t.last_input.elapsed() > Duration::from_millis(400) {
            t.reset(true);
        }
        drop(t);
        if front != "local.tippfix.app" && !front.is_empty() {
            *lock(&sh.last_other_app) = front;
        }
    } else {
        drop(cur);
    }

    // per ⌘Z zurückgenommene Wörter: ins eigene Wörterbuch
    let learned: Vec<String> = std::mem::take(&mut lock(&sh.typer).learned);
    if !learned.is_empty() {
        let mut e = write(&sh.engine);
        for w in learned {
            e.add_user_word(&w);
            settings::add_user_word(&w);
        }
        *last_words_mtime = std::fs::metadata(settings::user_words_file())
            .and_then(|m| m.modified())
            .ok();
        return;
    }

    // Hot-Reload, wenn der Nutzer `eigene-woerter.txt` im Editor gespeichert hat
    let mtime = std::fs::metadata(settings::user_words_file())
        .and_then(|m| m.modified())
        .ok();
    if mtime != *last_words_mtime {
        *last_words_mtime = mtime;
        let words = settings::load_user_words();
        write(&sh.engine).set_user_words(words);
    }
}

/// Hintergrund-Thread 2: fragt das lokale KI-Modell für unsichere Wörter und abgeschlossene Sätze.
fn ai_worker(sh: &'static Shared) {
    loop {
        std::thread::sleep(Duration::from_millis(50));
        // Ein Fehler in einem Durchgang darf den Hintergrund-Thread nie beenden.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ai_tick(sh)));
        if result.is_err() {
            lock(&sh.typer).reset(false);
        }
    }
}

/// Ein Durchgang des KI-Threads.
fn ai_tick(sh: &'static Shared) {
    let Some(llm) = sh.llm.get() else { return };
    let ai_enabled = lock(&sh.settings).ai_fix;
    if !ai_enabled || blocked(sh) {
        return;
    }
    let job = {
        let t = lock(&sh.typer);
        if t.last_input.elapsed() < Duration::from_millis(450) {
            return;
        }
        let engine = read(&sh.engine);
        match t.ai_job(&engine) {
            Some(j) if j.generation != sh.ai_tried.load(Ordering::SeqCst) => j,
            _ => return,
        }
    };
    sh.ai_tried.store(job.generation, Ordering::SeqCst);
    let corrected_sentence = if job.sentence_correction {
        read(&sh.engine).correct_sentence(llm, &job.text)
    } else {
        None
    };
    let fixes = if job.sentence_correction {
        Vec::new()
    } else {
        read(&sh.engine).context_fix(llm, &job.words, &job.flagged)
    };
    let mut t = lock(&sh.typer);
    if t.last_input.elapsed() < Duration::from_millis(250) || blocked(sh) {
        return;
    }
    let Some(_busy) = BusyGuard::try_acquire(&sh.busy) else {
        return;
    };
    let edit = if job.sentence_correction {
        let edit = corrected_sentence.as_deref().and_then(|text| t.apply_sentence_ai(&job, text));
        if edit.is_none() {
            t.mark_sentence_reviewed(&job);
        }
        edit
    } else {
        t.apply_ai(&job, &fixes)
    };
    drop(t);
    if let Some(edit) = edit {
        perform(&edit);
    }
}

const REWRITE_RULES: &str = " Antworte nur mit dem neuen Text, ohne Anführungszeichen, ohne Erklärung.";

/// ⌥⌘J: markierten Text (oder den letzten Satz) umformulieren.
fn rewrite(sh: &'static Shared) {
    let Some(llm) = sh.llm.get() else { return };
    if blocked_context(sh) {
        return;
    }
    let Some(_busy) = BusyGuard::try_acquire(&sh.busy) else { return };
    std::thread::sleep(Duration::from_millis(300)); // bis die Umformulieren-Tasten losgelassen sind
    os::wait_modifiers_released();
    if blocked_context(sh) {
        return;
    }
    let mode: RewriteMode = lock(&sh.settings).rewrite_mode;
    let system = format!("{}{}", mode.prompt(), REWRITE_RULES);
    let mut cb = arboard::Clipboard::new().ok();
    let old = cb.as_mut().and_then(|c| c.get_text().ok());
    if let Some(c) = cb.as_mut() {
        let _ = c.clear();
    }
    os::copy_selection();
    // Aktiv pollen statt festem Sleep: schnell in nativen Apps (~20–40 ms), robust in Browser/Electron (bis 400 ms).
    let mut selection = None;
    let poll_start = Instant::now();
    while poll_start.elapsed() < Duration::from_millis(400) {
        std::thread::sleep(Duration::from_millis(20));
        if let Some(s) = cb.as_mut().and_then(|c| c.get_text().ok()).filter(|s| !s.trim().is_empty()) {
            selection = Some(s);
            break;
        }
    }
    if let Some(sel) = selection {
        let tokens = (sel.chars().count() as u32) + 64;
        if let Ok(new) = llm.chat(&system, &sel, tokens) {
            let new = new.trim();
            if !new.is_empty() && !blocked_context(sh) {
                if let Some(c) = cb.as_mut() {
                    let _ = c.set_text(new.to_string());
                }
                os::paste_clipboard();
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    } else {
        let snap = {
            let t = lock(&sh.typer);
            t.current_sentence().map(|(n, s)| (n, s, t.generation))
        };
        if let Some((removed, text, g)) = snap {
            let body = text.trim_end();
            let trailing = &text[body.len()..];
            let tokens = (body.chars().count() as u32) + 64;
            if let Ok(new) = llm.chat(&system, body, tokens) {
                let new = new.trim();
                if !new.is_empty() && !blocked_context(sh) {
                    let full = format!("{new}{trailing}");
                    let should_type = {
                        let mut t = lock(&sh.typer);
                        if t.generation == g {
                            t.replaced_tail(removed, &full);
                            true
                        } else {
                            false
                        }
                    };
                    if should_type {
                        os::backspaces(removed);
                        os::type_text(&full);
                    }
                }
            }
        }
    }
    // alte Zwischenablage wiederherstellen
    if let Some(c) = cb.as_mut() {
        match old {
            Some(o) => {
                let _ = c.set_text(o);
            }
            None => {
                let _ = c.clear();
            }
        }
    }
}

fn icon() -> tray_icon::Icon {
    // kleines Tastatur-Symbol, 32×32, schwarz (macOS färbt es passend ein)
    let (w, h) = (32usize, 32usize);
    let mut px = vec![0u8; w * h * 4];
    // Mac: schwarz (macOS färbt es ein). Windows: Blau, damit es auf hellen und dunklen Taskleisten zu sehen ist.
    let rgb: [u8; 3] = if cfg!(target_os = "macos") { [0, 0, 0] } else { [0x2D, 0x7F, 0xF9] };
    let mut set = |x: usize, y: usize| {
        let i = (y * w + x) * 4;
        px[i..i + 3].copy_from_slice(&rgb);
        px[i + 3] = 255;
    };
    for x in 2..30 {
        for t in 0..2 {
            set(x, 7 + t);
            set(x, 23 + t);
        }
    }
    for y in 7..25 {
        for t in 0..2 {
            set(2 + t, y);
            set(28 + t, y);
        }
    }
    for row in [11usize, 15] {
        for k in 0..6 {
            let x0 = 6 + k * 4;
            for dx in 0..2 {
                for dy in 0..2 {
                    set(x0 + dx, row + dy);
                }
            }
        }
    }
    for x in 9..23 {
        for dy in 0..2 {
            set(x, 19 + dy);
        }
    }
    tray_icon::Icon::from_rgba(px, w as u32, h as u32).unwrap()
}

fn main() {
    // Fehler landen als Eintrag ohne Textinhalt im Protokoll (siehe log.rs)
    log::install_panic_hook();
    log::event(&format!("Start (Version {})", env!("CARGO_PKG_VERSION")));
    use tao::event::{Event, StartCause};
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};

    settings::ensure_home_dirs();
    let engine = match Engine::load(&settings::data_dir()) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("Wörterbücher fehlen: {e}");
            std::process::exit(1);
        }
    };
    let mut engine = engine;
    for w in settings::load_user_words() {
        engine.add_user_word(&w);
    }
    let sh: &'static Shared = Box::leak(Box::new(Shared {
        typer: Mutex::new(Typer::default()),
        engine: RwLock::new(engine),
        settings: Mutex::new(Settings::load()),
        front_app: Mutex::new(String::new()),
        last_other_app: Mutex::new(String::new()),
        llm: OnceLock::new(),
        llm_state: Mutex::new("KI startet …".into()),
        busy: AtomicBool::new(false),
        shutting_down: AtomicBool::new(false),
        ai_tried: AtomicU64::new(u64::MAX),
        tap_ok: AtomicBool::new(false),
        rewrite_tx: Mutex::new(None),
    }));

    // KI-Programm starten
    let child: &'static Mutex<Option<std::process::Child>> = Box::leak(Box::new(Mutex::new(None)));
    std::thread::spawn(move || match llm_server::start(&sh.shutting_down) {
        Ok((c, model_name)) => {
            if sh.shutting_down.load(Ordering::SeqCst) {
                if let Some(mut proc) = c {
                    let _ = proc.kill();
                    let _ = proc.wait();
                }
                return;
            }
            // None: ein eigenes KI-Programm von früher läuft schon und wird weiterverwendet
            let msg = match (&c, model_name.as_deref()) {
                (Some(_), Some(name)) => format!("KI gestartet ({name})"),
                (Some(_), None) => "KI gestartet".to_string(),
                (None, _) => "KI von früher weiterverwendet".to_string(),
            };
            log::event(&msg);
            *lock(child) = c;
            let _ = sh.llm.set(Llm::new(llm_server::PORT, llm_server::key()));
            *lock(&sh.llm_state) = "KI bereit".into();
        }
        Err(e) => {
            if !sh.shutting_down.load(Ordering::SeqCst) {
                log::event(&format!("KI aus: {e}"));
                *lock(&sh.llm_state) = format!("KI aus: {e}");
            }
        }
    });

    // Umformulieren-Aufträge
    let (tx, rx) = mpsc::channel::<()>();
    *lock(&sh.rewrite_tx) = Some(tx);
    std::thread::spawn(move || {
        while rx.recv().is_ok() {
            while rx.try_recv().is_ok() {}
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rewrite(sh))).is_err() {
                sh.busy.store(false, Ordering::SeqCst);
            }
        }
    });

    std::thread::spawn(move || monitor_worker(sh));
    std::thread::spawn(move || ai_worker(sh));

    // Tastatur mitlesen (wartet auf die Freigabe „Bedienungshilfen“)
    std::thread::spawn(move || {
        let mut asked = false;
        loop {
            if os::has_accessibility() {
                sh.tap_ok.store(true, Ordering::SeqCst);
                let _ = os::run_tap(move |raw| {
                    // Ein Fehler hier darf nie die ganze App beenden: die Taste geht dann einfach durch.
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match raw {
                        os::Raw::Key(k) => on_key(sh, k),
                        os::Raw::Mouse => {
                            lock(&sh.typer).reset(true);
                            os::TapAnswer::Keep
                        }
                    }))
                    .unwrap_or_else(|_| {
                        lock(&sh.typer).reset(false);
                        os::TapAnswer::Keep
                    })
                });
                sh.tap_ok.store(false, Ordering::SeqCst);
            } else if !asked {
                asked = true;
                os::open_accessibility_settings();
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });

    // Menüleiste
    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut event_loop = EventLoopBuilder::new().build();
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        event_loop.set_activation_policy(ActivationPolicy::Accessory);
    }
    let status = MenuItem::new("Tippfix startet …", false, None);
    let st = Settings::load();
    let pause = CheckMenuItem::new("Pause", true, st.paused, None);
    let ai = CheckMenuItem::new("KI-Satzkorrektur", true, st.ai_fix, None);
    let modes: Vec<CheckMenuItem> =
        RewriteMode::ALL.iter().map(|m| CheckMenuItem::new(m.label(), true, *m == st.rewrite_mode, None)).collect();
    let sub = Submenu::new(format!("Umformulieren mit {}", os::REWRITE_HINT), true);
    for m in &modes {
        let _ = sub.append(m);
    }
    let exclude = MenuItem::new("Aktuelle App ausnehmen", true, None);
    let reset_ex = MenuItem::new("Ausnahmen zurücksetzen", true, None);
    let words = MenuItem::new("Eigene Wörter bearbeiten …", true, None);
    let log_item = MenuItem::new("Protokoll anzeigen …", true, None);
    let access = MenuItem::new("Freigabe „Bedienungshilfen“ öffnen …", true, None);
    let quit = MenuItem::new("Tippfix beenden", true, None);
    let menu = Menu::new();
    let _ = menu.append(&status);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&pause);
    let _ = menu.append(&ai);
    let _ = menu.append(&sub);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&exclude);
    let _ = menu.append(&reset_ex);
    let _ = menu.append(&words);
    let _ = menu.append(&log_item);
    if os::ACCESS_MENU_VISIBLE {
        let _ = menu.append(&access);
    }
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&quit);
    drop(st);

    let mut tray: Option<tray_icon::TrayIcon> = None;
    let mut last_title = String::new();
    let mut last_state = String::new();
    let stop_llm = |sh: &Shared, child: &Mutex<Option<std::process::Child>>| {
        sh.shutting_down.store(true, Ordering::SeqCst);
        if let Some(mut c) = lock(child).take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    };
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(200));
        match event {
            Event::NewEvents(StartCause::Init) => {
                let builder = tray_icon::TrayIconBuilder::new();
                // Mac: schwarzes Schablonen-Symbol, das macOS passend einfärbt. Windows: farbiges Symbol.
                #[cfg(target_os = "macos")]
                let builder = builder.with_icon_templated(icon());
                #[cfg(not(target_os = "macos"))]
                let builder = builder.with_icon(icon());
                tray = builder
                    .with_menu(Box::new(menu.clone()))
                    .with_tooltip("Tippfix")
                    .build()
                    .ok();
            }
            Event::LoopDestroyed => {
                stop_llm(sh, child);
                return;
            }
            _ => {}
        }
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            let mut s = lock(&sh.settings);
            let mut dirty = false;
            if ev.id == pause.id() {
                s.paused = pause.is_checked();
                dirty = true;
            } else if ev.id == ai.id() {
                s.ai_fix = ai.is_checked();
                dirty = true;
            } else if let Some(i) = modes.iter().position(|m| m.id() == &ev.id) {
                s.rewrite_mode = RewriteMode::ALL[i];
                for (j, m) in modes.iter().enumerate() {
                    m.set_checked(i == j);
                }
                dirty = true;
            } else if ev.id == exclude.id() {
                let app = lock(&sh.last_other_app).clone();
                if !app.is_empty() && !s.excluded.contains(&app) {
                    s.excluded.push(app);
                    dirty = true;
                }
            } else if ev.id == reset_ex.id() {
                s.reset_excluded();
                dirty = true;
            } else if ev.id == words.id() {
                let f = settings::user_words_file();
                if !f.exists() {
                    settings::add_user_word("Tippfix");
                }
                os::open_text_file(&f);
            } else if ev.id == access.id() {
                os::open_accessibility_settings();
            } else if ev.id == log_item.id() {
                os::open_text_file(&log::file());
            } else if ev.id == quit.id() {
                log::event("Ende: über das Menü beendet");
                stop_llm(sh, child);
                *control_flow = ControlFlow::Exit;
            }
            if dirty {
                s.save();
            }
        }
        // Status und Titel (nur bei Änderung an AppKit weiterreichen)
        let state = if !sh.tap_ok.load(Ordering::SeqCst) {
            "⚠︎ Freigabe „Bedienungshilfen“ fehlt".to_string()
        } else {
            format!("Tippfix läuft · {}{}", lock(&sh.llm_state), os::extra_status())
        };
        if state != last_state {
            status.set_text(&state);
            last_state = state;
        }
        let title = if !sh.tap_ok.load(Ordering::SeqCst) {
            "⚠︎".to_string()
        } else if sh.busy.load(Ordering::SeqCst) {
            "✍︎ …".to_string()
        } else if lock(&sh.settings).paused {
            "⏸".to_string()
        } else {
            let t = lock(&sh.typer);
            let s = show_suggestions(sh, &t);
            if s.is_empty() {
                String::new()
            } else {
                s.iter().enumerate().map(|(i, w)| format!("{}{} {w}", os::SUGGEST_PREFIX, i + 1)).collect::<Vec<_>>().join("  ")
            }
        };
        if title != last_title {
            if let Some(t) = &tray {
                // Mac: Text neben dem Symbol. Windows kennt das nicht: dort steht es im Tooltip.
                #[cfg(target_os = "macos")]
                t.set_title(if title.is_empty() { None } else { Some(&title) });
                #[cfg(not(target_os = "macos"))]
                {
                    let tip = if title.is_empty() { "Tippfix".to_string() } else { format!("Tippfix · {title}") };
                    let _ = t.set_tooltip(Some(tip));
                }
            }
            last_title = title;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::BusyGuard;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn busy_guard_is_mutually_exclusive_and_resets_on_drop() {
        let flag = AtomicBool::new(false);
        let guard = BusyGuard::try_acquire(&flag).expect("first acquire succeeds");
        assert!(flag.load(Ordering::SeqCst));
        assert!(BusyGuard::try_acquire(&flag).is_none());
        drop(guard);
        assert!(!flag.load(Ordering::SeqCst));
        assert!(BusyGuard::try_acquire(&flag).is_some());
    }
}
