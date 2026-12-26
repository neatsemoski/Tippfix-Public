//! Einstellungen und Ordner. Alles liegt nur auf diesem Rechner.

use serde_json::{json, Value};
use std::path::PathBuf;

/// ~/Library/Application Support/Tippfix (Mac) bzw. %APPDATA%\Tippfix (Windows)
pub fn home() -> PathBuf {
    if let Ok(p) = std::env::var("TIPPFIX_HOME") {
        return PathBuf::from(p);
    }
    #[cfg(target_os = "macos")]
    {
        let h = std::env::var("HOME").unwrap_or_default();
        PathBuf::from(h).join("Library/Application Support/Tippfix")
    }
    #[cfg(not(target_os = "macos"))]
    {
        PathBuf::from(std::env::var("APPDATA").unwrap_or_default()).join("Tippfix")
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RewriteMode {
    Natural,
    Shorter,
    Casual,
    Formal,
    Correct,
}

impl RewriteMode {
    pub const ALL: [RewriteMode; 5] =
        [RewriteMode::Natural, RewriteMode::Shorter, RewriteMode::Casual, RewriteMode::Formal, RewriteMode::Correct];

    pub fn label(self) -> &'static str {
        match self {
            RewriteMode::Natural => "Natürlicher",
            RewriteMode::Shorter => "Kürzer",
            RewriteMode::Casual => "Lockerer",
            RewriteMode::Formal => "Förmlicher",
            RewriteMode::Correct => "Nur Fehler korrigieren",
        }
    }

    fn key(self) -> &'static str {
        match self {
            RewriteMode::Natural => "natural",
            RewriteMode::Shorter => "shorter",
            RewriteMode::Casual => "casual",
            RewriteMode::Formal => "formal",
            RewriteMode::Correct => "correct",
        }
    }

    pub fn prompt(self) -> &'static str {
        match self {
            RewriteMode::Natural => "Formuliere den Text natürlicher und flüssiger, so wie man im Alltag spricht. \
                Behalte Sprache (Deutsch oder Englisch), Bedeutung, Du/Sie und ungefähre Länge bei. Korrigiere alle Fehler.",
            RewriteMode::Shorter => "Formuliere den Text kürzer und klarer. Behalte Sprache, Bedeutung und Du/Sie bei. Korrigiere alle Fehler.",
            RewriteMode::Casual => "Formuliere den Text lockerer und freundlicher. Behalte Sprache und Bedeutung bei. Korrigiere alle Fehler.",
            RewriteMode::Formal => "Formuliere den Text förmlicher und höflicher, passend für eine geschäftliche Nachricht. \
                Behalte Sprache und Bedeutung bei. Korrigiere alle Fehler.",
            RewriteMode::Correct => "Korrigiere nur Rechtschreibung, Grammatik und Zeichensetzung. Ändere sonst nichts.",
        }
    }
}

pub struct Settings {
    pub paused: bool,
    pub ai_fix: bool,
    pub rewrite_mode: RewriteMode,
    pub excluded: Vec<String>,
}

/// Programme, in denen nie korrigiert wird (Code, Terminal, Passwort-Manager).
/// Unter Windows sind es die Namen der Programmdateien in Kleinbuchstaben.
#[cfg(target_os = "windows")]
const DEFAULT_EXCLUDED: &[&str] = &[
    // Terminals und Eingabeaufforderung
    "windowsterminal.exe",
    "wt.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "conhost.exe",
    "mintty.exe",
    "alacritty.exe",
    "wezterm-gui.exe",
    // Code-Editoren und Entwicklungsumgebungen
    "code.exe",
    "cursor.exe",
    "devenv.exe",
    "idea64.exe",
    "pycharm64.exe",
    "webstorm64.exe",
    "clion64.exe",
    "rider64.exe",
    "sublime_text.exe",
    "notepad++.exe",
    "zed.exe",
    // Passwort-Manager
    "1password.exe",
    "keepass.exe",
    "keepassxc.exe",
    "bitwarden.exe",
    "dashlane.exe",
    // Fernsteuerung und virtuelle Maschinen: dort läuft ggf. ein eigenes Tippfix
    "mstsc.exe",
    "vmware.exe",
    "vmplayer.exe",
    "vmware-vmx.exe",
    "virtualbox.exe",
    "virtualboxvm.exe",
    "teamviewer.exe",
    "anydesk.exe",
    "tippfix.exe",
];

#[cfg(target_os = "macos")]
const DEFAULT_EXCLUDED: &[&str] = &[
    "com.apple.Terminal",
    "com.googlecode.iterm2",
    "com.mitchellh.ghostty",
    "dev.warp.Warp-Stable",
    "org.alacritty",
    "net.kovidgoyal.kitty",
    "com.microsoft.VSCode",
    "com.todesktop.230313mzl4w4u92",
    "com.apple.dt.Xcode",
    "com.jetbrains.",
    "dev.zed.Zed",
    "com.sublimetext.4",
    "com.1password.1password",
    "com.agilebits.onepassword7",
    "org.keepassxc.keepassxc",
    "com.bitwarden.desktop",
    "com.apple.keychainaccess",
    "com.apple.Passwords",
    "local.tippfix.app",
    // Fernsteuerung und virtuelle Maschinen: dort läuft ggf. ein eigenes Tippfix
    "com.apple.ScreenSharing",
    "com.parallels.",
    "com.vmware.fusion",
    "com.utmapp.UTM",
    "com.microsoft.rdc.macos",
    "com.teamviewer.TeamViewer",
    "com.philandro.anydesk",
    "com.citrix.receiver.icaviewer.mac",
];

impl Settings {
    fn file() -> PathBuf {
        home().join("einstellungen.json")
    }

    pub fn load() -> Settings {
        let v: Value = std::fs::read_to_string(Self::file())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or(Value::Null);
        let mode = v["umformulieren"].as_str().unwrap_or("natural");
        Settings {
            paused: v["pause"].as_bool().unwrap_or(false),
            ai_fix: v["ki_satzkorrektur"].as_bool().unwrap_or(true),
            rewrite_mode: RewriteMode::ALL.into_iter().find(|m| m.key() == mode).unwrap_or(RewriteMode::Natural),
            excluded: v["ausgenommene_apps"]
                .as_array()
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_else(|| DEFAULT_EXCLUDED.iter().map(|s| s.to_string()).collect()),
        }
    }

    pub fn save(&self) {
        let v = json!({
            "pause": self.paused,
            "ki_satzkorrektur": self.ai_fix,
            "umformulieren": self.rewrite_mode.key(),
            "ausgenommene_apps": self.excluded,
        });
        let _ = std::fs::create_dir_all(home());
        let _ = std::fs::write(Self::file(), serde_json::to_string_pretty(&v).unwrap());
    }

    pub fn reset_excluded(&mut self) {
        self.excluded = DEFAULT_EXCLUDED.iter().map(|s| s.to_string()).collect();
    }

    pub fn is_excluded(&self, bundle: &str) -> bool {
        self.excluded.iter().any(|e| if e.ends_with('.') { bundle.starts_with(e.as_str()) } else { bundle == e })
    }
}

/// Eigene Wörter: eine Textdatei, ein Wort pro Zeile. Kann man selbst bearbeiten.
pub fn user_words_file() -> PathBuf {
    home().join("eigene-woerter.txt")
}

pub fn load_user_words() -> Vec<String> {
    std::fs::read_to_string(user_words_file())
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect()
}

pub fn add_user_word(word: &str) {
    use std::io::Write;
    let path = user_words_file();
    let new = !path.exists();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        if new {
            let _ = writeln!(f, "# Eigene Wörter: werden nie korrigiert. Ein Wort pro Zeile.");
        }
        let _ = writeln!(f, "{word}");
    }
}
