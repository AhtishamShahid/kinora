//! The WebSocket subset CDP needs (RFC 6455, client side): one plain-TCP
//! connection to Chromium's loopback DevTools endpoint, text messages,
//! fragmentation, ping/pong and close. No TLS, no extensions, no compression.

use std::hash::{BuildHasher, Hasher};
use std::io;

use base64::Engine as _;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

/// Largest message accepted from the browser (a PDF or a screenshot of a big
/// deck arrives as one base64 message).
const MAX_MESSAGE: usize = 1 << 30;

/// A received message.
#[derive(Debug)]
pub enum Message {
    Text(String),
    Ping(Vec<u8>),
    Close,
}

pub struct Reader {
    r: BufReader<OwnedReadHalf>,
}

pub struct Writer {
    w: OwnedWriteHalf,
    seed: u64,
}

fn bad(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

/// A pseudo-random 64-bit value (mask keys and the handshake nonce only need
/// to be unpredictable to intermediaries; this connection has none).
fn random_u64() -> u64 {
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    h.finish()
}

/// Connect to `ws://host:port/path` and complete the opening handshake.
pub async fn connect(url: &str) -> io::Result<(Reader, Writer)> {
    let rest = url.strip_prefix("ws://").ok_or_else(|| bad(format!("unsupported DevTools URL {url}")))?;
    let (authority, path) = rest.find('/').map_or((rest, "/"), |i| (&rest[..i], &rest[i..]));
    let stream = TcpStream::connect(authority).await?;
    stream.set_nodelay(true)?;
    let (r, mut w) = stream.into_split();
    let mut r = BufReader::with_capacity(64 * 1024, r);

    let key = base64::engine::general_purpose::STANDARD.encode([random_u64().to_le_bytes(), random_u64().to_be_bytes()].concat());
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {authority}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    w.write_all(request.as_bytes()).await?;

    let mut status = String::new();
    r.read_line(&mut status).await?;
    if !status.starts_with("HTTP/1.1 101") {
        return Err(bad(format!("DevTools handshake refused: {}", status.trim_end())));
    }
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).await? == 0 {
            return Err(bad("DevTools handshake ended early"));
        }
        if line == "\r\n" {
            break;
        }
    }
    Ok((Reader { r }, Writer { w, seed: random_u64() }))
}

impl Reader {
    /// The next complete message; `None` at end of stream.
    pub async fn next(&mut self) -> io::Result<Option<Message>> {
        let mut assembled: Vec<u8> = Vec::new();
        let mut assembling = false;
        loop {
            let mut head = [0u8; 2];
            match self.r.read_exact(&mut head).await {
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
                Err(e) => return Err(e),
            }
            let fin = head[0] & 0x80 != 0;
            let opcode = head[0] & 0x0f;
            let masked = head[1] & 0x80 != 0;
            let len = match head[1] & 0x7f {
                126 => u64::from(self.r.read_u16().await?),
                127 => self.r.read_u64().await?,
                n => u64::from(n),
            };
            let len = usize::try_from(len).ok().filter(|l| assembled.len() + l <= MAX_MESSAGE).ok_or_else(|| bad("DevTools message too large"))?;
            let mask = if masked {
                let mut m = [0u8; 4];
                self.r.read_exact(&mut m).await?;
                Some(m)
            } else {
                None
            };
            let mut payload = vec![0u8; len];
            self.r.read_exact(&mut payload).await?;
            if let Some(m) = mask {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= m[i % 4];
                }
            }
            match opcode {
                0x0 if assembling => {
                    assembled.extend_from_slice(&payload);
                    if fin {
                        return text(assembled).map(Some);
                    }
                }
                0x1 | 0x2 if !assembling => {
                    if fin {
                        return text(payload).map(Some);
                    }
                    assembling = true;
                    assembled = payload;
                }
                0x8 => return Ok(Some(Message::Close)),
                0x9 => return Ok(Some(Message::Ping(payload))),
                0xA => {}
                _ => return Err(bad(format!("unexpected WebSocket opcode {opcode}"))),
            }
        }
    }
}

fn text(bytes: Vec<u8>) -> io::Result<Message> {
    String::from_utf8(bytes).map(Message::Text).map_err(|_| bad("DevTools sent invalid UTF-8"))
}

impl Writer {
    pub async fn send_text(&mut self, text: &str) -> io::Result<()> {
        self.frame(0x1, text.as_bytes()).await
    }

    pub async fn send_pong(&mut self, payload: &[u8]) -> io::Result<()> {
        self.frame(0xA, payload).await
    }

    pub async fn send_close(&mut self) -> io::Result<()> {
        self.frame(0x8, &[]).await
    }

    async fn frame(&mut self, opcode: u8, payload: &[u8]) -> io::Result<()> {
        // xorshift64 for the per-frame mask key.
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        let mask = self.seed.to_le_bytes();
        let mut out = Vec::with_capacity(payload.len() + 14);
        out.push(0x80 | opcode);
        match payload.len() {
            n @ 0..=0x7D => out.push(0x80 | u8::try_from(n).unwrap_or(0x7D)),
            n @ 0x7E..=0xFFFF => {
                out.push(0x80 | 0x7E);
                out.extend_from_slice(&u16::try_from(n).unwrap_or(u16::MAX).to_be_bytes());
            }
            n => {
                out.push(0x80 | 0x7F);
                out.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        out.extend_from_slice(&mask[..4]);
        out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        self.w.write_all(&out).await?;
        self.w.flush().await
    }
}
