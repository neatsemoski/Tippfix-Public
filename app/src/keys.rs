//! Plattform-unabhängige Beschreibung einer gedrückten Taste.
//! Mac und Windows übersetzen ihre eigenen Tastencodes in diese Form, der Rest der App kennt nur das hier.

/// Art der Taste. Alles, was für die Korrektur wichtig ist, bekommt einen eigenen Wert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Backspace,
    Enter,
    Space,
    Escape,
    /// Pfeile, Tab, Entf, Pos1, Ende, Bild auf/ab, F-Tasten …: danach ist die Schreibposition unbekannt.
    Navigation,
    /// Der Buchstabe Z (für Rückgängig). Nach dem Buchstaben, nicht nach der Tastenposition,
    /// weil QWERTZ und QWERTY das Z an verschiedenen Stellen haben.
    Z,
    /// Der Buchstabe J (für Umformulieren).
    J,
    /// 1, 2 oder 3 in der oberen Zahlenreihe (für Vorschläge).
    Digit(u8),
    Other,
}

pub struct KeyEvent {
    pub kind: Kind,
    /// Das Zeichen, das die Taste tippt (leer, wenn keins).
    pub text: String,
    /// ⌘ auf dem Mac, Strg unter Windows.
    pub cmd: bool,
    /// Zweite Steuerungstaste (nur Mac: ctrl). Unter Windows immer false.
    pub ctrl: bool,
    /// ⌥ auf dem Mac, linke Alt-Taste unter Windows. Die rechte Alt-Taste (AltGr) zählt nicht.
    pub alt: bool,
    pub shift: bool,
}

pub enum Raw {
    Key(KeyEvent),
    Mouse,
}

pub enum TapAnswer {
    Keep,
    Drop,
}
