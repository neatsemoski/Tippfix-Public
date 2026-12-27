//! Startet das lokale KI-Programm (llama.cpp) – nur erreichbar von diesem Rechner (127.0.0.1).

use crate::settings::home;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const PORT: u16 = 9931;

pub fn key() -> String {
    let path = home().join("llm.key");
    if let Ok(k) = std::fs::read_to_string(&path)
        && k.trim().len() >= 32
    {
        return k.trim().to_string();
    }
    let mut bytes = [0u8; 24];
    fill_random(&mut bytes);
    // Eine Zufallsquelle, die nichts liefert, darf nie zu einem erratbaren Schlüssel führen.
    assert!(bytes.iter().any(|&b| b != 0), "Zufallsquelle nicht verfügbar");
    let k: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let _ = std::fs::create_dir_all(home());
    let _ = std::fs::write(&path, &k);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    k
}

/// Zufallszahlen vom Betriebssystem (Mac: /dev/urandom, Windows: BCryptGenRandom).
fn fill_random(buf: &mut [u8]) {
    #[cfg(unix)]
    {
        if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
            let _ = f.read_exact(buf);
        }
    }
    #[cfg(windows)]
    {
        use windows::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
        unsafe {
            let _ = BCryptGenRandom(None, buf, BCRYPT_USE_SYSTEM_PREFERRED_RNG);
        }
    }
}

fn model_file() -> Option<PathBuf> {
    pick_model(&home().join("models"), ram_gb())
}

/// Wählt das Modell im Ordner `dir`. Dateien, deren Größe nicht lesbar ist (zum Beispiel ein Link ohne Ziel),
/// werden übersprungen. Früher galten sie als „größtmöglich“ und wurden bei viel Arbeitsspeicher gewählt,
/// das KI-Programm brach dann sofort ab.
fn pick_model(dir: &Path, ram_gb: u64) -> Option<PathBuf> {
    let mut v: Vec<(u64, PathBuf)> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "gguf") && !p.to_string_lossy().contains("mmproj"))
        .filter_map(|p| {
            let meta = std::fs::metadata(&p).ok()?; // folgt Links; ohne Ziel: Fehler, also überspringen
            meta.is_file().then_some((meta.len(), p))
        })
        .collect();
    // nach Dateigröße sortieren: klein zuerst
    v.sort_by_key(|(len, _)| *len);
    // ab 24 GB Arbeitsspeicher das größte Modell (z. B. 12B), sonst das kleinste (z. B. 2B)
    let chosen = if ram_gb >= 24 { v.pop() } else { v.into_iter().next() };
    chosen.map(|(_, path)| path)
}

/// Arbeitsspeicher in GB.
fn ram_gb() -> u64 {
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("/usr/sbin/sysctl").args(["-n", "hw.memsize"]).output();
        if let Ok(o) = out
            && let Ok(b) = String::from_utf8_lossy(&o.stdout).trim().parse::<u64>()
        {
            return b / (1024 * 1024 * 1024);
        }
    }
    #[cfg(windows)]
    {
        use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut status = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        if unsafe { GlobalMemoryStatusEx(&mut status) }.is_ok() {
            return status.ullTotalPhys / (1024 * 1024 * 1024);
        }
    }
    16
}

fn healthy() -> bool {
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, PORT);
    let Ok(mut s) = TcpStream::connect_timeout(&addr.into(), Duration::from_millis(300)) else { return false };
    let _ = s.set_read_timeout(Some(Duration::from_secs(1)));
    let _ = s.write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    let mut r = String::new();
    let _ = s.read_to_string(&mut r);
    r.starts_with("HTTP/1.1 200")
}

/// HTTP-Statuscode einer GET-Anfrage an das KI-Programm auf `port` (nur 127.0.0.1), optional mit Schlüssel.
fn http_status(port: u16, path: &str, bearer: Option<&str>) -> Option<u16> {
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    let mut s = TcpStream::connect_timeout(&addr.into(), Duration::from_millis(500)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let auth = bearer.map(|b| format!("Authorization: Bearer {b}\r\n")).unwrap_or_default();
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{auth}Connection: close\r\n\r\n").as_bytes()).ok()?;
    let mut r = String::new();
    let _ = s.read_to_string(&mut r);
    r.strip_prefix("HTTP/1.1 ")?.get(..3)?.parse().ok()
}

/// Ist das ein KI-Programm, das unseren Schlüssel kennt und ohne ihn niemanden bedient?
/// Dann ist es unser eigenes von einem früheren Start, zum Beispiel nach einem Absturz übrig geblieben.
/// Ein fremder Dienst kennt den Schlüssel nicht, und einer ohne Schlüsselpflicht fällt am zweiten Test durch.
fn is_our_server_at(port: u16, key: &str) -> bool {
    http_status(port, "/v1/models", Some(key)) == Some(200)
        && http_status(port, "/v1/models", Some("falscher-schluessel")) == Some(401)
}

fn ensure_port_available(port: u16) -> Result<(), String> {
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    TcpListener::bind(addr)
        .map(drop)
        .map_err(|e| format!("Port {port} ist belegt; unbekanntem KI-Dienst wird nicht vertraut: {e}"))
}

/// Startet den eigenen Server und wartet, bis er bereit ist.
/// Gibt `(None, None)` zurück, wenn schon ein eigenes KI-Programm von früher läuft: das wird weiterverwendet.
pub fn start(shutting_down: &AtomicBool) -> Result<(Option<Child>, Option<String>), String> {
    if shutting_down.load(Ordering::SeqCst) {
        return Err("App wird beendet".into());
    }
    let key = key();
    if is_our_server_at(PORT, &key) {
        return Ok((None, None));
    }
    ensure_port_available(PORT)?;
    let bin = crate::settings::llama_bin();
    let model = model_file().ok_or("kein KI-Modell im Ordner models")?;
    let model_name = model.file_name().map(|n| n.to_string_lossy().into_owned());
    let mut command = Command::new(&bin);
    // Windows: kein Konsolenfenster für das KI-Programm
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command
        .arg("-m")
        .arg(&model)
        .args(["--host", "127.0.0.1", "--port", &PORT.to_string()])
        .args(["--offline", "--no-webui", "--no-webui-mcp-proxy", "--no-slots"])
        .args(["-ngl", "99", "-c", "4096"])
        .arg("--api-key-file")
        .arg(home().join("llm.key"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{}: {e}", bin.display()))?;
    // stderr während des Starts kurz mitlesen (enthält vor Bereitschaft keinen Nutzertext)
    // und danach endlos verwerfen, damit der Pipe-Puffer llama-server nie blockiert.
    let last_err = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let keep_err = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    if let Some(stderr) = child.stderr.take() {
        let last_err = std::sync::Arc::clone(&last_err);
        let keep_err = std::sync::Arc::clone(&keep_err);
        std::thread::spawn(move || {
            use std::io::BufRead;
            let reader = std::io::BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                if keep_err.load(std::sync::atomic::Ordering::Relaxed) {
                    let trimmed = line.trim();
                    if !trimmed.is_empty()
                        && let Ok(mut slot) = last_err.lock()
                    {
                        *slot = trimmed.chars().take(160).collect();
                    }
                }
            }
        });
    }
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(120) {
        if shutting_down.load(Ordering::SeqCst) {
            keep_err.store(false, Ordering::Relaxed);
            let _ = child.kill();
            let _ = child.wait();
            return Err("App wird beendet".into());
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                std::thread::sleep(Duration::from_millis(50));
                let detail = last_err.lock().map(|s| s.clone()).unwrap_or_default();
                return if detail.is_empty() {
                    Err(format!("KI-Programm wurde beendet: {status}"))
                } else {
                    Err(format!("KI-Programm wurde beendet ({status}): {detail}"))
                };
            }
            Ok(None) => {}
            Err(e) => {
                keep_err.store(false, Ordering::Relaxed);
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("KI-Programmstatus kann nicht geprüft werden: {e}"));
            }
        }
        if healthy() {
            keep_err.store(false, Ordering::Relaxed);
            return Ok((Some(child), model_name));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    keep_err.store(false, Ordering::Relaxed);
    let _ = child.kill();
    let _ = child.wait();
    Err("KI-Programm antwortet nicht".into())
}

#[cfg(test)]
mod tests {
    use super::{ensure_port_available, is_our_server_at, pick_model};
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, SocketAddrV4, TcpListener};

    fn model_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("tippfix-model-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn model_choice_follows_memory_and_size() {
        let dir = model_dir("size");
        std::fs::write(dir.join("klein.gguf"), vec![0u8; 10]).unwrap();
        std::fs::write(dir.join("gross.gguf"), vec![0u8; 100]).unwrap();
        assert_eq!(pick_model(&dir, 36).unwrap().file_name().unwrap(), "gross.gguf");
        assert_eq!(pick_model(&dir, 8).unwrap().file_name().unwrap(), "klein.gguf");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Regression: ein Link ohne Ziel wurde als „größtes Modell“ gewählt, die KI startete nie (Mac, 22.–23.11.).
    #[cfg(unix)]
    #[test]
    fn link_without_target_is_never_chosen() {
        let dir = model_dir("deadlink");
        std::fs::write(dir.join("klein.gguf"), vec![0u8; 10]).unwrap();
        std::fs::write(dir.join("gross.gguf"), vec![0u8; 100]).unwrap();
        std::os::unix::fs::symlink(dir.join("gibt-es-nicht.gguf"), dir.join("tot.gguf")).unwrap();
        assert_eq!(pick_model(&dir, 36).unwrap().file_name().unwrap(), "gross.gguf");
        assert_eq!(pick_model(&dir, 8).unwrap().file_name().unwrap(), "klein.gguf");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_unusable_models_means_no_model() {
        let dir = model_dir("none");
        std::fs::create_dir_all(dir.join("ordner.gguf")).unwrap(); // ein Ordner ist kein Modell
        assert!(pick_model(&dir, 36).is_none());
        assert!(pick_model(&dir.join("gibt-es-nicht"), 36).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Kleiner Schein-Server: antwortet 200 auf alles (`requires_key` false) oder 200 nur mit dem Schlüssel
    /// "richtig" und sonst 401 (`requires_key` true).
    fn fake_server(requires_key: bool) -> u16 {
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { break };
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]);
                let ok = !requires_key || request.contains("Bearer richtig");
                let reply = if ok { "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}" } else { "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n" };
                let _ = s.write_all(reply.as_bytes());
            }
        });
        port
    }

    #[test]
    fn recognizes_its_own_server_by_the_key() {
        assert!(is_our_server_at(fake_server(true), "richtig"));
    }

    #[test]
    fn does_not_trust_foreign_or_open_servers() {
        // kennt den Schlüssel nicht
        assert!(!is_our_server_at(fake_server(true), "falsch"));
        // verlangt gar keinen Schlüssel: kann nicht unser Server sein
        assert!(!is_our_server_at(fake_server(false), "richtig"));
        // niemand antwortet
        let closed = {
            let l = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).unwrap();
            l.local_addr().unwrap().port()
        };
        assert!(!is_our_server_at(closed, "richtig"));
    }

    #[test]
    fn refuses_an_occupied_loopback_port() {
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();

        let error = ensure_port_available(port).unwrap_err();

        assert!(error.contains("unbekanntem KI-Dienst wird nicht vertraut"));
    }
}
