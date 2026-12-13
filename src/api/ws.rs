// SPDX-License-Identifier: GPL-3.0-only
//! A small WebSocket client (RFC 6455) for the JSON-RPC API and the web shell, pinned to the server's
//! certificate like everything else (Http.kt). Client frames are masked; pings are answered by the
//! writer task, so a quiet socket stays open. Plain ws:// only for an http:// address the user accepted.

use std::sync::Arc;

use base64::Engine;
use rand::RngCore;
use sha1::Digest;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::TnError;

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

pub enum Message {
    Binary(Vec<u8>),
    Text(String),
    /// The answer to our ping: the connection is alive.
    Pong,
    Close,
}

enum Out {
    Text(String),
    Binary(Vec<u8>),
    Pong(Vec<u8>),
    Ping,
    Close,
}

/// The receiving half.
pub struct Reader {
    r: tokio::io::ReadHalf<Box<dyn Stream>>,
    out: tokio::sync::mpsc::UnboundedSender<Out>,
    /// The largest message accepted; a bigger one ends the connection.
    max: usize,
}

/// The sending half: cheap to clone, never blocks. Frames go out in order from a writer task.
#[derive(Clone)]
pub struct Sender(tokio::sync::mpsc::UnboundedSender<Out>);

impl Sender {
    pub fn text(&self, s: String) -> bool {
        self.0.send(Out::Text(s)).is_ok()
    }
    pub fn binary(&self, b: Vec<u8>) -> bool {
        self.0.send(Out::Binary(b)).is_ok()
    }
    pub fn ping(&self) -> bool {
        self.0.send(Out::Ping).is_ok()
    }
    pub fn close(&self) {
        let _ = self.0.send(Out::Close);
    }
    pub fn is_closed(&self) -> bool {
        self.0.is_closed()
    }
}

/// Opens a WebSocket to `url` (ws:// or wss://), pinned to `pin` (SHA-256 hex, "" for none).
/// `max_message` caps the size of one message.
pub async fn connect(url: &str, pin: &str, max_message: usize) -> Result<(Reader, Sender), TnError> {
    let u = url::Url::parse(url).map_err(|_| TnError::InsecureAddress)?;
    let secure = match u.scheme() {
        "wss" => true,
        "ws" => false,
        _ => return Err(TnError::InsecureAddress),
    };
    let host = u.host_str().ok_or(TnError::Unreachable("host".into()))?.trim_matches(|c| c == '[' || c == ']').to_string();
    let port = u.port_or_known_default().unwrap_or(if secure { 443 } else { 80 });
    let tcp = tokio::time::timeout(std::time::Duration::from_secs(15), tokio::net::TcpStream::connect((host.as_str(), port)))
        .await
        .map_err(|_| TnError::Unreachable("timeout".into()))?
        .map_err(|e| TnError::from_io(&e))?;
    let _ = tcp.set_nodelay(true);
    let mut stream: Box<dyn Stream> = if secure {
        let cfg = super::tls::client_config(if pin.is_empty() { None } else { Some(pin.to_string()) });
        let connector = tokio_rustls::TlsConnector::from(Arc::new(cfg));
        let name = rustls::pki_types::ServerName::try_from(host.clone()).map_err(|_| TnError::Unreachable("name".into()))?;
        let tls = tokio::time::timeout(std::time::Duration::from_secs(15), connector.connect(name, tcp)).await.map_err(|_| TnError::Unreachable("timeout".into()))?;
        Box::new(tls.map_err(|e| TnError::from_io(&e))?)
    } else {
        Box::new(tcp)
    };
    let mut key = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut key);
    let key = base64::engine::general_purpose::STANDARD.encode(key);
    let target = match u.query() {
        Some(q) => format!("{}?{}", u.path(), q),
        None => u.path().to_string(),
    };
    let host_header = match u.port() {
        Some(p) => format!("{}:{p}", u.host_str().unwrap_or("")),
        None => u.host_str().unwrap_or("").to_string(),
    };
    let req = format!(
        "GET {target} HTTP/1.1\r\nHost: {host_header}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nUser-Agent: {}\r\n\r\n",
        super::USER_AGENT
    );
    stream.write_all(req.as_bytes()).await.map_err(|e| TnError::from_io(&e))?;
    // The answer's head, byte by byte up to the blank line (frames may follow right after).
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        let n = tokio::time::timeout(std::time::Duration::from_secs(20), stream.read(&mut b))
            .await
            .map_err(|_| TnError::Unreachable("timeout".into()))?
            .map_err(|e| TnError::from_io(&e))?;
        if n == 0 || head.len() > 16384 {
            return Err(TnError::Unreachable("closed".into()));
        }
        head.push(b[0]);
    }
    let text = String::from_utf8_lossy(&head).to_string();
    let mut lines = text.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let code: u16 = status_line.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    if code != 101 {
        return Err(match code {
            // The address answered over HTTPS but has no TrueNAS API there.
            404 => TnError::NotTrueNas(Some(format!("WebSocket {}: HTTP 404", u.path()))),
            // A reverse proxy answers 502/503/504 while TrueNAS itself is down or rebooting.
            500..=599 => TnError::Unreachable(format!("HTTP {code}")),
            _ => TnError::NotTrueNas(Some(format!("WebSocket {}: HTTP {code}", u.path()))),
        });
    }
    let expected = base64::engine::general_purpose::STANDARD.encode(sha1::Sha1::digest(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()));
    let accept = lines.filter_map(|l| l.split_once(':')).find(|(k, _)| k.trim().eq_ignore_ascii_case("sec-websocket-accept")).map(|(_, v)| v.trim().to_string());
    if accept.as_deref() != Some(expected.as_str()) {
        return Err(TnError::NotTrueNas(Some("WebSocket handshake".into())));
    }
    let (r, w) = tokio::io::split(stream);
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(write_loop(w, rx));
    Ok((Reader { r, out: tx.clone(), max: max_message }, Sender(tx)))
}

async fn write_loop(mut w: tokio::io::WriteHalf<Box<dyn Stream>>, mut rx: tokio::sync::mpsc::UnboundedReceiver<Out>) {
    while let Some(o) = rx.recv().await {
        let r = match o {
            Out::Text(s) => send_frame(&mut w, 0x1, s.as_bytes()).await,
            Out::Binary(b) => send_frame(&mut w, 0x2, &b).await,
            Out::Pong(p) => send_frame(&mut w, 0xA, &p).await,
            Out::Ping => send_frame(&mut w, 0x9, b"").await,
            Out::Close => {
                let _ = send_frame(&mut w, 0x8, &1000u16.to_be_bytes()).await;
                let _ = w.shutdown().await;
                break;
            }
        };
        if r.is_err() {
            break;
        }
    }
}

async fn send_frame(w: &mut tokio::io::WriteHalf<Box<dyn Stream>>, op: u8, data: &[u8]) -> std::io::Result<()> {
    let mut out = Vec::with_capacity(data.len() + 14);
    out.push(0x80 | op);
    let len = data.len();
    if len < 126 {
        out.push(0x80 | len as u8);
    } else if len < 65536 {
        out.push(0x80 | 126);
        out.extend((len as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend((len as u64).to_be_bytes());
    }
    let mut mask = [0u8; 4];
    rand::thread_rng().fill_bytes(&mut mask);
    out.extend(mask);
    out.extend(data.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    w.write_all(&out).await?;
    w.flush().await
}

impl Reader {
    async fn frame(&mut self) -> std::io::Result<(bool, u8, Vec<u8>)> {
        let mut h = [0u8; 2];
        self.r.read_exact(&mut h).await?;
        let fin = h[0] & 0x80 != 0;
        let op = h[0] & 0x0f;
        let masked = h[1] & 0x80 != 0;
        let mut len = (h[1] & 0x7f) as u64;
        if len == 126 {
            let mut b = [0u8; 2];
            self.r.read_exact(&mut b).await?;
            len = u16::from_be_bytes(b) as u64;
        } else if len == 127 {
            let mut b = [0u8; 8];
            self.r.read_exact(&mut b).await?;
            len = u64::from_be_bytes(b);
        }
        if len as usize > self.max {
            return Err(std::io::Error::other("message too large"));
        }
        let mut mask = [0u8; 4];
        if masked {
            self.r.read_exact(&mut mask).await?;
        }
        let mut data = vec![0u8; len as usize];
        self.r.read_exact(&mut data).await?;
        if masked {
            for (i, b) in data.iter_mut().enumerate() {
                *b ^= mask[i % 4];
            }
        }
        Ok((fin, op, data))
    }

    /// The next message; Close when the connection ends.
    pub async fn next(&mut self) -> Message {
        let mut buf: Vec<u8> = Vec::new();
        let mut kind = 0u8;
        loop {
            let Ok((fin, op, data)) = self.frame().await else { return Message::Close };
            match op {
                0x0 => {
                    if buf.len() + data.len() > self.max {
                        return Message::Close;
                    }
                    buf.extend(data)
                }
                0x1 | 0x2 => {
                    kind = op;
                    buf = data;
                }
                0x8 => {
                    let _ = self.out.send(Out::Close);
                    return Message::Close;
                }
                0x9 => {
                    let _ = self.out.send(Out::Pong(data));
                    continue;
                }
                0xA => return Message::Pong,
                _ => continue,
            }
            if fin {
                return if kind == 0x1 { Message::Text(String::from_utf8_lossy(&buf).to_string()) } else { Message::Binary(std::mem::take(&mut buf)) };
            }
        }
    }
}
