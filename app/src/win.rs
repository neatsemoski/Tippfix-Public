//! Windows: Tastatur mitlesen (Low-Level-Hook), Tasten selbst tippen, aktive App, Passwortfelder.

pub use crate::keys::{KeyEvent, Kind, Raw, TapAnswer};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::RwLock;
use std::time::{Duration, Instant};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, GetKeyboardLayout, SendInput, ToUnicodeEx, INPUT, INPUT_0, INPUT_KEYBOARD,
    KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_RBUTTONDOWN, WM_SYSKEYDOWN,
};

/// Markierung für Tasten, die wir selbst tippen (damit wir sie nicht wieder prüfen).
const MAGIC: usize = 0x7469_7066_6978;

// Windows-Tastencodes (virtuelle Tasten), als Zahlen, damit hier nichts doppelt importiert werden muss.
const VK_BACK: u32 = 0x08;
const VK_TAB: u32 = 0x09;
const VK_RETURN: u32 = 0x0D;
const VK_SHIFT: u32 = 0x10;
const VK_CONTROL: u32 = 0x11;
const VK_MENU: u32 = 0x12; // Alt
const VK_CAPITAL: u32 = 0x14;
const VK_ESCAPE: u32 = 0x1B;
const VK_SPACE: u32 = 0x20;
const VK_PRIOR: u32 = 0x21;
const VK_NEXT: u32 = 0x22;
const VK_END: u32 = 0x23;
const VK_HOME: u32 = 0x24;
const VK_LEFT: u32 = 0x25;
const VK_DOWN: u32 = 0x28;
const VK_INSERT: u32 = 0x2D;
const VK_DELETE: u32 = 0x2E;
const VK_LWIN: u32 = 0x5B;
const VK_RWIN: u32 = 0x5C;
const VK_F1: u32 = 0x70;
const VK_F24: u32 = 0x87;
const VK_NUMLOCK: u32 = 0x90;
const VK_SCROLL: u32 = 0x91;
const VK_LSHIFT: u32 = 0xA0;
const VK_RSHIFT: u32 = 0xA1;
const VK_LCONTROL: u32 = 0xA2;
const VK_RCONTROL: u32 = 0xA3;
const VK_LMENU: u32 = 0xA4;
const VK_RMENU: u32 = 0xA5; // rechte Alt-Taste = AltGr
const VK_PACKET: u32 = 0xE7; // von anderen Programmen eingespeistes Unicode-Zeichen

pub const KEY_RETURN: u16 = VK_RETURN as u16;

/// Texte, die je nach Betriebssystem anders heißen.
pub const REWRITE_HINT: &str = "Strg+Alt+J";
pub const SUGGEST_PREFIX: &str = "Alt+";
/// Unter Windows gibt es keine Freigabe „Bedienungshilfen“.
pub const ACCESS_MENU_VISIBLE: bool = false;

type Handler = Box<dyn Fn(Raw) -> TapAnswer + Send + Sync + 'static>;
static HANDLER: RwLock<Option<Handler>> = RwLock::new(None);
/// Steht der Fokus gerade in einem Passwortfeld? (Wird von einem Hintergrund-Thread aktuell gehalten.)
/// Startwert „geschützt“: bis die erste Antwort von UI Automation da ist, wird nichts korrigiert.
static SECURE: AtomicBool = AtomicBool::new(true);
/// Läuft die Passwortfeld-Erkennung (UI Automation)?
static UIA_READY: AtomicBool = AtomicBool::new(false);
/// Eine Tottaste (^, ´, `) wurde gedrückt: das nächste Zeichen setzt sich damit zusammen und
/// weicht von dem ab, was wir mitlesen. Bis zum Ende des Wortes wird deshalb nichts korrigiert.
static DEAD_KEY_WORD: AtomicBool = AtomicBool::new(false);

/// Windows braucht keine Freigabe zum Mitlesen der Tastatur.
pub fn has_accessibility() -> bool {
    true
}

pub fn open_accessibility_settings() {}

/// Ist gerade ein Passwortfeld aktiv?
/// Im Zweifel geschützt: läuft die Passwortfeld-Erkennung nicht, korrigiert Tippfix gar nichts.
pub fn secure_input() -> bool {
    !UIA_READY.load(Ordering::Relaxed) || SECURE.load(Ordering::Relaxed)
}

/// Zusatzzeile für das Statusmenü: sagt ehrlich, ob der Passwortschutz läuft.
pub fn extra_status() -> String {
    if UIA_READY.load(Ordering::Relaxed) {
        " · Passwortschutz an".to_string()
    } else {
        " · Passwortschutz AUS, darum korrigiert Tippfix nichts".to_string()
    }
}

/// Textdatei im Editor öffnen.
pub fn open_text_file(path: &std::path::Path) {
    let _ = std::process::Command::new("notepad.exe").arg(path).spawn();
}

/// Name der Programmdatei im Vordergrund in Kleinbuchstaben, z. B. "chrome.exe".
pub fn frontmost_bundle_id() -> String {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return String::new();
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid as *mut u32));
        if pid == 0 {
            return String::new();
        }
        // Programme mit Administratorrechten lassen sich nicht öffnen: UIPI blockiert dort ohnehin SendInput.
        // Mit "<elevated>" werden erhöhte Fenster sicher ausgenommen, statt dort Tasten zu verschlucken.
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return "<elevated>".to_string();
        };
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(handle);
        if !ok {
            return String::new();
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase()
    }
}

fn is_down(vk: u32) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16) & 0x8000 != 0 }
}

/// Reine Modifier-Tasten (Umschalt, Strg, Alt, Windows, Feststell, …): erzeugen keinen Text.
fn is_modifier(vk: u32) -> bool {
    matches!(
        vk,
        VK_SHIFT
            | VK_LSHIFT
            | VK_RSHIFT
            | VK_CONTROL
            | VK_LCONTROL
            | VK_RCONTROL
            | VK_MENU
            | VK_LMENU
            | VK_RMENU
            | VK_LWIN
            | VK_RWIN
            | VK_CAPITAL
            | VK_NUMLOCK
            | VK_SCROLL
    )
}

/// Windows-Tastencode in die gemeinsame Tastenart übersetzen.
/// Der Code gilt für den Buchstaben der aktuellen Tastaturbelegung (auf QWERTZ liegt das Z dort,
/// wo auf QWERTY das Y ist), das passt also für alle Belegungen.
pub fn classify(vk: u32) -> Kind {
    match vk {
        VK_BACK => Kind::Backspace,
        VK_RETURN => Kind::Enter,
        VK_SPACE => Kind::Space,
        VK_ESCAPE => Kind::Escape,
        VK_TAB | VK_PRIOR | VK_NEXT | VK_END | VK_HOME | VK_INSERT | VK_DELETE | VK_PACKET => Kind::Navigation,
        VK_LEFT..=VK_DOWN => Kind::Navigation, // Pfeile links, oben, rechts, unten
        VK_F1..=VK_F24 => Kind::Navigation,
        0x4A => Kind::J,
        0x5A => Kind::Z,
        0x31 => Kind::Digit(1),
        0x32 => Kind::Digit(2),
        0x33 => Kind::Digit(3),
        _ => Kind::Other,
    }
}

/// Das Zeichen, das die Taste mit der aktuellen Belegung tippt.
/// Gibt (Text, Tottaste) zurück. Der Tastaturzustand wird dabei nicht verändert (Flag 4).
fn key_text(vk: u32, scan: u32, shift: bool, altgr: bool) -> (String, bool) {
    unsafe {
        let mut state = [0u8; 256];
        if shift {
            state[VK_SHIFT as usize] = 0x80;
        }
        if altgr {
            state[VK_CONTROL as usize] = 0x80;
            state[VK_MENU as usize] = 0x80;
        }
        if (GetKeyState(VK_CAPITAL as i32) & 1) != 0 {
            state[VK_CAPITAL as usize] = 0x01;
        }
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        let layout = GetKeyboardLayout(thread);
        let mut buf = [0u16; 16];
        let n = ToUnicodeEx(vk, scan, &state, &mut buf, 0x4, Some(layout));
        if n < 0 {
            (String::new(), true)
        } else if n == 0 {
            (String::new(), false)
        } else {
            let len = (n as usize).min(buf.len());
            (String::from_utf16_lossy(&buf[..len]), false)
        }
    }
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // code 0 = HC_ACTION: Nachricht ist für uns bestimmt
    if code == 0 {
        let msg = wparam.0 as u32;
        if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
            let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            let vk = kb.vkCode;
            let ours = kb.dwExtraInfo == MAGIC;
            if !ours
                && !is_modifier(vk)
                && let Ok(guard) = HANDLER.read()
                && let Some(handler) = guard.as_ref()
            {
                let ev = build_event(vk, kb.scanCode);
                // Ein Fehler im Handler darf nie die App beenden (dieser Rückruf darf nicht abstürzen)
                let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler(Raw::Key(ev))))
                    .unwrap_or(TapAnswer::Keep);
                if matches!(answer, TapAnswer::Drop) {
                    return LRESULT(1); // Taste verschlucken
                }
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn build_event(vk: u32, scan: u32) -> KeyEvent {
    let shift = is_down(VK_SHIFT) || is_down(VK_LSHIFT) || is_down(VK_RSHIFT);
    let ctrl_down = is_down(VK_LCONTROL) || is_down(VK_RCONTROL);
    let win_down = is_down(VK_LWIN) || is_down(VK_RWIN);
    // AltGr (rechte Alt-Taste) meldet Windows als Strg + Alt: das ist keine Tastenkombination, sondern ein Zeichen.
    let altgr = is_down(VK_RMENU) && ctrl_down;
    let cmd = ctrl_down && !altgr;
    let alt = is_down(VK_LMENU);
    if win_down {
        DEAD_KEY_WORD.store(false, Ordering::Relaxed);
        return KeyEvent { kind: Kind::Navigation, text: String::new(), cmd: false, ctrl: false, alt: false, shift };
    }
    let mut kind = classify(vk);
    let mut text = String::new();
    // Zeichen nur, wenn keine Tastenkombination gedrückt ist
    if !cmd && !alt {
        let (t, dead) = key_text(vk, scan, shift, altgr);
        text = t;
        if dead {
            // Tottaste: das nächste Zeichen setzt sich damit zusammen
            DEAD_KEY_WORD.store(true, Ordering::Relaxed);
            kind = Kind::Navigation;
        }
    }
    if DEAD_KEY_WORD.load(Ordering::Relaxed) {
        match kind {
            Kind::Space | Kind::Enter => DEAD_KEY_WORD.store(false, Ordering::Relaxed), // Wort zu Ende
            Kind::Other | Kind::Z | Kind::J | Kind::Digit(_) if !text.is_empty() => kind = Kind::Navigation,
            _ => {}
        }
    }
    KeyEvent { kind, text, cmd, ctrl: false, alt, shift }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == 0 {
        let msg = wparam.0 as u32;
        if (msg == WM_LBUTTONDOWN || msg == WM_RBUTTONDOWN || msg == WM_MBUTTONDOWN)
            && let Ok(guard) = HANDLER.read()
            && let Some(handler) = guard.as_ref()
        {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler(Raw::Mouse)));
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Startet das Mitlesen. Läuft für immer im aufrufenden Thread (mit eigener Nachrichtenschleife).
/// Gibt Err zurück, wenn Windows den Hook nicht erlaubt.
pub fn run_tap(handler: impl Fn(Raw) -> TapAnswer + Send + Sync + 'static) -> Result<(), ()> {
    if let Ok(mut guard) = HANDLER.write() {
        *guard = Some(Box::new(handler));
    }
    unsafe {
        let module = GetModuleHandleW(PCWSTR::null()).map_err(|_| ())?;
        let instance = HINSTANCE(module.0);
        let keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), Some(instance), 0).map_err(|_| ())?;
        let Ok(mouse) = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), Some(instance), 0) else {
            let _ = UnhookWindowsHookEx(keyboard);
            return Err(());
        };
        start_password_watcher();
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = UnhookWindowsHookEx(keyboard);
        let _ = UnhookWindowsHookEx(mouse);
    }
    Ok(())
}

/// Hält `SECURE` aktuell: fragt alle 80 ms über UI Automation, ob das Feld mit dem Fokus ein Passwortfeld ist.
/// Das läuft im Hintergrund, weil die Abfrage bei manchen Programmen langsam ist und der Tastatur-Hook
/// innerhalb von 300 ms antworten muss.
fn start_password_watcher() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let uia: IUIAutomation = match CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) {
            Ok(u) => u,
            Err(_) => return, // UIA_READY bleibt false: Tippfix korrigiert nichts, das Statusmenü sagt es
        };
        UIA_READY.store(true, Ordering::Relaxed);
        loop {
            let secure = uia
                .GetFocusedElement()
                .and_then(|element| element.CurrentIsPassword())
                .map(|b| b.as_bool())
                // Kann Windows die Frage nicht beantworten, gilt das Feld als Passwortfeld (im Zweifel nicht anfassen)
                .unwrap_or(true);
            SECURE.store(secure, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(80));
        }
    });
}

// ---------------------------------------------------------------------------------------------
// Tasten selbst tippen
// ---------------------------------------------------------------------------------------------

fn key_input(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: MAGIC },
        },
    }
}

fn send(inputs: &[INPUT]) {
    // in Päckchen, damit auch lange Texte sicher ankommen
    for chunk in inputs.chunks(200) {
        let sent = unsafe { SendInput(chunk, std::mem::size_of::<INPUT>() as i32) };
        if (sent as usize) < chunk.len() {
            crate::log::event("Windows SendInput unvollständig (evtl. erhöhtes Fenster / UIPI)");
            break;
        }
    }
}

/// Eine Taste drücken und loslassen.
pub fn tap_key(vk: u16) {
    send(&[key_input(vk, 0, KEYBD_EVENT_FLAGS(0)), key_input(vk, 0, KEYEVENTF_KEYUP)]);
}

pub fn backspaces(n: usize) {
    let mut inputs = Vec::with_capacity(n * 2);
    for _ in 0..n {
        inputs.push(key_input(VK_BACK as u16, 0, KEYBD_EVENT_FLAGS(0)));
        inputs.push(key_input(VK_BACK as u16, 0, KEYEVENTF_KEYUP));
    }
    send(&inputs);
}

/// Zerlegt Text an Zeilenumbrüchen (\r\n, \n, \r), damit jeder Umbruch genau eine Return-Taste sendet.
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

/// Text tippen. Jedes Zeichen geht als Unicode-Zeichen raus, das funktioniert auf jeder Tastaturbelegung.
pub fn type_text(s: &str) {
    let lines = split_lines(s);
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            tap_key(KEY_RETURN);
        }
        if line.is_empty() {
            continue;
        }
        let utf16: Vec<u16> = line.encode_utf16().collect();
        // Max. 100 UTF-16-Einheiten (= 200 INPUT-Events) pro Paket, ohne Surrogate-Pairs zu trennen.
        for chunk in utf16_chunks(&utf16, 100) {
            let mut inputs = Vec::with_capacity(chunk.len() * 2);
            for &unit in chunk {
                inputs.push(key_input(0, unit, KEYEVENTF_UNICODE));
                inputs.push(key_input(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
            }
            send(&inputs);
        }
    }
}

fn ctrl_combo(letter: u16) {
    send(&[
        key_input(VK_CONTROL as u16, 0, KEYBD_EVENT_FLAGS(0)),
        key_input(letter, 0, KEYBD_EVENT_FLAGS(0)),
        key_input(letter, 0, KEYEVENTF_KEYUP),
        key_input(VK_CONTROL as u16, 0, KEYEVENTF_KEYUP),
    ]);
}

/// Markierten Text kopieren (Strg+C).
pub fn copy_selection() {
    ctrl_combo(0x43);
}

/// Zwischenablage einfügen (Strg+V).
pub fn paste_clipboard() {
    ctrl_combo(0x56);
}

/// Wartet (höchstens 3 Sekunden), bis Strg und Alt losgelassen sind. Sonst käme Strg+Alt+C an statt Strg+C.
pub fn wait_modifiers_released() {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3)
        && (is_down(VK_CONTROL) || is_down(VK_MENU) || is_down(VK_LMENU) || is_down(VK_RMENU))
    {
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_keycodes_become_neutral_kinds() {
        assert_eq!(classify(0x08), Kind::Backspace);
        assert_eq!(classify(0x0D), Kind::Enter);
        assert_eq!(classify(0x20), Kind::Space);
        assert_eq!(classify(0x1B), Kind::Escape);
        for nav in [0x09, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x2D, 0x2E, 0x70, 0x7B, 0xE7] {
            assert_eq!(classify(nav), Kind::Navigation, "{nav:#x}");
        }
        assert_eq!(classify(0x4A), Kind::J);
        assert_eq!(classify(0x5A), Kind::Z);
        assert_eq!(classify(0x31), Kind::Digit(1));
        assert_eq!(classify(0x33), Kind::Digit(3));
        assert_eq!(classify(0x41), Kind::Other);
    }

    #[test]
    fn split_lines_treats_crlf_as_single_break() {
        assert_eq!(split_lines("Hallo\r\nWelt"), vec!["Hallo", "Welt"]);
        assert_eq!(split_lines("A\r\nB\nC\r"), vec!["A", "B", "C", ""]);
    }

    #[test]
    fn utf16_chunks_never_split_surrogate_pairs() {
        let text = format!("{}😀ok", "a".repeat(99));
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let chunks = utf16_chunks(&utf16, 100);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), 99);
        assert_eq!(String::from_utf16(chunks[1]).unwrap(), "😀ok");
    }
}
