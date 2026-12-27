//! Verbindung zum lokalen KI-Modell (llama.cpp-Server).
//! Die Adresse ist fest 127.0.0.1 (dieser Rechner). Es gibt keinen Weg, hier eine andere Adresse einzustellen.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::time::Duration;

pub struct Llm {
    port: u16,
    key: String,
    pub timeout: Duration,
}

impl Llm {
    pub fn new(port: u16, key: String) -> Llm {
        Llm { port, key, timeout: Duration::from_secs(20) }
    }

    /// Schickt eine Anweisung + Text, gibt die Antwort zurück.
    pub fn chat(&self, system: &str, user: &str, max_tokens: u32) -> Result<String, String> {
        let body = serde_json::json!({
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": user}
            ],
            "max_tokens": max_tokens,
            "temperature": 0,
            "chat_template_kwargs": {"enable_thinking": false}
        })
        .to_string();
        let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, self.port);
        let mut s = TcpStream::connect_timeout(&addr.into(), Duration::from_secs(2)).map_err(|e| e.to_string())?;
        s.set_read_timeout(Some(self.timeout)).ok();
        s.set_write_timeout(Some(self.timeout)).ok();
        let req = format!(
            "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            self.key,
            body.len(),
            body
        );
        s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
        let mut resp = Vec::new();
        s.read_to_end(&mut resp).map_err(|e| e.to_string())?;
        let sep = resp.windows(4).position(|w| w == b"\r\n\r\n").ok_or("keine Antwort")?;
        let head = String::from_utf8_lossy(&resp[..sep]);
        let raw_body = &resp[sep + 4..];
        if !(head.starts_with("HTTP/1.1 200") || head.starts_with("HTTP/1.0 200")) {
            return Err(head.lines().next().unwrap_or("Fehler").to_string());
        }
        let body_bytes = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
            dechunk_bytes(raw_body)
        } else {
            raw_body.to_vec()
        };
        let body = String::from_utf8_lossy(&body_bytes);
        let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        v["choices"][0]["message"]["content"]
            .as_str()
            .map(|s| s.trim().to_string())
            .ok_or_else(|| "leere Antwort".to_string())
    }
}

/// Dekodiert HTTP-Chunked-Bodies byteweise, bevor UTF-8 interpretiert wird
/// (verhindert Panics/Korruption, wenn ein mehrbytiger Umlaut auf eine Chunk-Grenze fällt).
fn dechunk_bytes(mut rest: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(pos) = rest.windows(2).position(|w| w == b"\r\n") {
        let size_line = std::str::from_utf8(&rest[..pos]).unwrap_or("");
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let Ok(n) = usize::from_str_radix(size_hex, 16) else { break };
        let tail = &rest[pos + 2..];
        if n == 0 || tail.len() < n {
            break;
        }
        out.extend_from_slice(&tail[..n]);
        rest = tail[n..].strip_prefix(b"\r\n").unwrap_or(&tail[n..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::dechunk_bytes;

    #[test]
    fn dechunk_preserves_multibyte_utf8_split_across_chunks() {
        // "für" in UTF-8: [0x66, 0xc3, 0xbc, 0x72] — 'ü' wird genau zwischen zwei Chunks geteilt
        let mut wire = Vec::new();
        wire.extend_from_slice(b"2;ext=1\r\n");
        wire.extend_from_slice(&[0x66, 0xc3]);
        wire.extend_from_slice(b"\r\n2\r\n");
        wire.extend_from_slice(&[0xbc, 0x72]);
        wire.extend_from_slice(b"\r\n0\r\n\r\n");

        let decoded = dechunk_bytes(&wire);
        assert_eq!(std::str::from_utf8(&decoded).unwrap(), "für");
    }

    #[test]
    fn dechunk_keeps_leading_newlines_inside_chunk_payload() {
        let wire = b"1\r\nA\r\n3\r\n\r\nB\r\n0\r\n\r\n";
        assert_eq!(dechunk_bytes(wire), b"A\r\nB");
    }
}
