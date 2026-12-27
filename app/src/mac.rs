//! Mac: Tastatur mitlesen (Event Tap), Tasten selbst tippen, aktive App, Passwortfelder.

use core_foundation::base::TCFType;
use core_foundation::runloop::{kCFRunLoopCommonModes, CFRunLoop};
use core_graphics::event::{
    CGEvent, CGEventFlags, CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventType,
    CallbackResult, EventField,
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use foreign_types::ForeignType;
use std::ffi::c_void;
use std::os::raw::c_ulong;
use std::sync::atomic::{AtomicPtr, Ordering};

/// Markierung für Tasten, die wir selbst tippen (damit wir sie nicht wieder prüfen).
const MAGIC: i64 = 0x7469_7066_6978;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn CGEventKeyboardGetUnicodeString(event: *mut c_void, max: c_ulong, actual: *mut c_ulong, buf: *mut u16);
    fn AXIsProcessTrusted() -> bool;
    fn CGEventTapEnable(tap: *mut c_void, enable: bool);
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> bool;
}

/// Hat die App die Freigabe „Bedienungshilfen“?
pub fn has_accessibility() -> bool {
    unsafe { AXIsProcessTrusted() }
}

fn spawn_reaped(mut cmd: std::process::Command) {
    if let Ok(mut child) = cmd.spawn() {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

pub fn open_accessibility_settings() {
    let mut cmd = std::process::Command::new("open");
    cmd.arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility");
    spawn_reaped(cmd);
}

/// Ist gerade ein Passwortfeld aktiv? (macOS schaltet dann „sichere Eingabe“ ein.)
pub fn secure_input() -> bool {
    unsafe { IsSecureEventInputEnabled() }
}

/// Kennung der App im Vordergrund, z. B. "com.apple.mail".
pub fn frontmost_bundle_id() -> String {
    objc2::rc::autoreleasepool(|_| {
        let ws = objc2_app_kit::NSWorkspace::sharedWorkspace();
        ws.frontmostApplication()
            .and_then(|app| app.bundleIdentifier())
            .map(|s| s.to_string())
            .unwrap_or_default()
    })
}

pub use crate::keys::{KeyEvent, Kind, Raw, TapAnswer};

/// Texte, die je nach Betriebssystem anders heißen.
pub const REWRITE_HINT: &str = "⌥⌘J";
pub const SUGGEST_PREFIX: &str = "⌥";
pub const ACCESS_MENU_VISIBLE: bool = true;

/// Mac-Tastencode (und Zeichen) in die gemeinsame Tastenart übersetzen.
pub fn classify(keycode: u16, text: &str) -> Kind {
    match keycode {
        51 => Kind::Backspace,
        36 | 76 => Kind::Enter,
        49 => Kind::Space,
        53 => Kind::Escape,
        48 | 117 | 115 | 119 | 116 | 121 | 123..=126 => Kind::Navigation,
        38 => Kind::J,
        18 => Kind::Digit(1),
        19 => Kind::Digit(2),
        20 => Kind::Digit(3),
        _ => {
            // Z nach dem Buchstaben, nicht nach der Taste (QWERTZ und QWERTY haben Z an verschiedenen Stellen)
            let is_z = if text.is_empty() { keycode == 6 } else { text.eq_ignore_ascii_case("z") };
            if is_z { Kind::Z } else { Kind::Other }
        }
    }
}

/// Zusatzzeile für das Statusmenü (nur Windows hat hier etwas zu sagen).
pub fn extra_status() -> String {
    String::new()
}

/// Wartet, bis die Umformulieren-Tasten losgelassen sind (Mac: feste Pause reicht).
pub fn wait_modifiers_released() {}

/// Textdatei im Standard-Editor öffnen.
pub fn open_text_file(path: &std::path::Path) {
    let mut cmd = std::process::Command::new("open");
    cmd.arg("-e").arg(path);
    spawn_reaped(cmd);
}

static TAP_PORT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

fn event_text(ev: &CGEvent) -> String {
    let mut buf = [0u16; 16];
    let mut n: c_ulong = 0;
    unsafe { CGEventKeyboardGetUnicodeString(ev.as_ptr() as *mut c_void, buf.len() as c_ulong, &mut n, buf.as_mut_ptr()) };
    let len = (n as usize).min(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// Startet das Mitlesen. Läuft für immer im aufrufenden Thread.
/// Gibt Err zurück, wenn die Freigabe fehlt.
pub fn run_tap(handler: impl Fn(Raw) -> TapAnswer + Send + 'static) -> Result<(), ()> {
    let tap = CGEventTap::new(
        CGEventTapLocation::Session,
        CGEventTapPlacement::HeadInsertEventTap,
        CGEventTapOptions::Default,
        vec![
            CGEventType::KeyDown,
            CGEventType::LeftMouseDown,
            CGEventType::RightMouseDown,
            CGEventType::OtherMouseDown,
        ],
        move |_proxy, etype, ev| {
            match etype {
                CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput => {
                    let p = TAP_PORT.load(Ordering::SeqCst);
                    if !p.is_null() {
                        unsafe { CGEventTapEnable(p, true) };
                    }
                    return CallbackResult::Keep;
                }
                CGEventType::KeyDown => {}
                _ => {
                    // Ein Fehler im Handler darf nie die App beenden (dieser Rückruf darf nicht abstürzen)
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler(Raw::Mouse)));
                    return CallbackResult::Keep;
                }
            }
            if ev.get_integer_value_field(EventField::EVENT_SOURCE_USER_DATA) == MAGIC {
                return CallbackResult::Keep; // von uns selbst getippt
            }
            let flags = ev.get_flags();
            let keycode = ev.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE) as u16;
            let text = event_text(ev);
            let k = KeyEvent {
                kind: classify(keycode, &text),
                text,
                cmd: flags.contains(CGEventFlags::CGEventFlagCommand),
                ctrl: flags.contains(CGEventFlags::CGEventFlagControl),
                alt: flags.contains(CGEventFlags::CGEventFlagAlternate),
                shift: flags.contains(CGEventFlags::CGEventFlagShift),
            };
            let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler(Raw::Key(k))))
                .unwrap_or(TapAnswer::Keep);
            match answer {
                TapAnswer::Keep => CallbackResult::Keep,
                TapAnswer::Drop => CallbackResult::Drop,
            }
        },
    )?;
    TAP_PORT.store(tap.mach_port().as_concrete_TypeRef() as *mut c_void, Ordering::SeqCst);
    let src = tap.mach_port().create_runloop_source(0).map_err(|_| ())?;
    CFRunLoop::get_current().add_source(&src, unsafe { kCFRunLoopCommonModes });
    tap.enable();
    CFRunLoop::run_current();
    TAP_PORT.store(std::ptr::null_mut(), Ordering::SeqCst);
    Ok(())
}

fn post(keycode: u16, down: bool, text: Option<&[u16]>, flags: CGEventFlags) {
    let Ok(src) = CGEventSource::new(CGEventSourceStateID::Private) else { return };
    let Ok(ev) = CGEvent::new_keyboard_event(src, keycode, down) else { return };
    ev.set_flags(flags);
    ev.set_integer_value_field(EventField::EVENT_SOURCE_USER_DATA, MAGIC);
    if let Some(t) = text {
        ev.set_string_from_utf16_unchecked(t);
    }
    ev.post(CGEventTapLocation::Session);
}

pub const KEY_BACKSPACE: u16 = 51;
pub const KEY_RETURN: u16 = 36;
const KEY_C: u16 = 8;
const KEY_V: u16 = 9;

pub fn tap_key(keycode: u16) {
    post(keycode, true, None, CGEventFlags::CGEventFlagNull);
    post(keycode, false, None, CGEventFlags::CGEventFlagNull);
}

pub fn backspaces(n: usize) {
    for _ in 0..n {
        tap_key(KEY_BACKSPACE);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    if n > 0 {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Zerlegt Text an Zeilenumbrüchen (\r\n, \n, \r), damit jeder Umbruch als echte Return-Taste gesendet wird.
fn split_lines(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let bytes = s.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            parts.push(&s[start..i]);
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
            start = i;
        } else if bytes[i] == b'\n' {
            parts.push(&s[start..i]);
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    parts.push(&s[start..]);
    parts
}

/// Zerlegt UTF-16 in Stücke bis `max_units`, ohne Surrogate-Pairs (z. B. Emojis) zu teilen.
fn utf16_chunks(utf16: &[u16], max_units: usize) -> Vec<&[u16]> {
    let max_units = max_units.max(2);
    let mut out = Vec::new();
    let mut start = 0;
    while start < utf16.len() {
        let mut end = (start + max_units).min(utf16.len());
        if end < utf16.len() && (0xD800..=0xDBFF).contains(&utf16[end - 1]) {
            end -= 1;
        }
        out.push(&utf16[start..end]);
        start = end;
    }
    out
}

/// Text tippen (in Stücken, weil macOS pro Tastendruck nur wenige Zeichen erlaubt).
pub fn type_text(s: &str) {
    let lines = split_lines(s);
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            tap_key(KEY_RETURN);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        if line.is_empty() {
            continue;
        }
        let utf16: Vec<u16> = line.encode_utf16().collect();
        for chunk in utf16_chunks(&utf16, 16) {
            post(0, true, Some(chunk), CGEventFlags::CGEventFlagNull);
            post(0, false, Some(chunk), CGEventFlags::CGEventFlagNull);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
}

/// Markierten Text kopieren (⌘C).
pub fn copy_selection() {
    post(KEY_C, true, None, CGEventFlags::CGEventFlagCommand);
    post(KEY_C, false, None, CGEventFlags::CGEventFlagCommand);
}

/// Zwischenablage einfügen (⌘V).
pub fn paste_clipboard() {
    post(KEY_V, true, None, CGEventFlags::CGEventFlagCommand);
    post(KEY_V, false, None, CGEventFlags::CGEventFlagCommand);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_keycodes_become_neutral_kinds() {
        assert_eq!(classify(51, ""), Kind::Backspace);
        assert_eq!(classify(36, "\r"), Kind::Enter);
        assert_eq!(classify(76, ""), Kind::Enter);
        assert_eq!(classify(49, " "), Kind::Space);
        assert_eq!(classify(53, ""), Kind::Escape);
        for nav in [48, 117, 115, 119, 116, 121, 123, 124, 125, 126] {
            assert_eq!(classify(nav, ""), Kind::Navigation, "{nav}");
        }
        assert_eq!(classify(38, "j"), Kind::J);
        assert_eq!(classify(18, "1"), Kind::Digit(1));
        assert_eq!(classify(19, "2"), Kind::Digit(2));
        assert_eq!(classify(20, "3"), Kind::Digit(3));
        assert_eq!(classify(0, "a"), Kind::Other);
    }

    #[test]
    fn undo_key_follows_the_letter_not_the_position() {
        // QWERTZ: das Z liegt auf Tastencode 16, der Tastencode 6 ist dort das Y
        assert_eq!(classify(16, "z"), Kind::Z);
        assert_eq!(classify(16, "Z"), Kind::Z);
        assert_eq!(classify(6, "y"), Kind::Other);
        // ohne Zeichen gilt der Tastencode von QWERTY
        assert_eq!(classify(6, ""), Kind::Z);
    }

    #[test]
    fn split_lines_handles_embedded_newlines() {
        assert_eq!(split_lines("Hallo\nWelt"), vec!["Hallo", "Welt"]);
        assert_eq!(split_lines("A\r\nB\rC\n"), vec!["A", "B", "C", ""]);
        assert_eq!(split_lines("einzeilig"), vec!["einzeilig"]);
    }

    #[test]
    fn utf16_chunks_never_split_surrogate_pairs() {
        // 15 ASCII-Zeichen + Emoji (2 UTF-16-Einheiten) -> Grenze 15/16 würde das Surrogate-Pair teilen
        let text = "123456789012345😀ok";
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let chunks = utf16_chunks(&utf16, 16);
        assert_eq!(chunks.len(), 2);
        assert_eq!(String::from_utf16(chunks[0]).unwrap(), "123456789012345");
        assert_eq!(String::from_utf16(chunks[1]).unwrap(), "😀ok");
    }
}
