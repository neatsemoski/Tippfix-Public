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
        let req = format!(
            "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            self.key,
            body.len(),
            body
        );
        s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
        let mut resp = Vec::new();
        s.read_to_end(&mut resp).map_err(|e| e.to_string())?;
        let resp = String::from_utf8_lossy(&resp);
        let (head, body) = resp.split_once("\r\n\r\n").ok_or("keine Antwort")?;
        if !head.starts_with("HTTP/1.1 200") {
            return Err(head.lines().next().unwrap_or("Fehler").to_string());
        }
        let body = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
            dechunk(body)
        } else {
            body.to_string()
        };
        let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        v["choices"][0]["message"]["content"]
            .as_str()
            .map(|s| s.trim().to_string())
            .ok_or_else(|| "leere Antwort".to_string())
    }
}

fn dechunk(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some((size, tail)) = rest.split_once("\r\n") {
        let Ok(n) = usize::from_str_radix(size.trim(), 16) else { break };
        if n == 0 || tail.len() < n {
            break;
        }
        out.push_str(&tail[..n]);
        rest = tail[n..].trim_start_matches("\r\n");
    }
    out
}
