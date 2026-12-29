//! How CDP messages travel: `--remote-debugging-pipe` (fds 3 and 4; NUL-
//! terminated JSON) where a POSIX shell can wire the fds, else the loopback
//! WebSocket. The pipe is preferred: no listening port, and the browser exits
//! by itself when this process dies (it sees end-of-file on fd 3).

use std::io;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};

use crate::ws;

pub enum Incoming {
    Text(String),
    Ping(Vec<u8>),
}

pub enum Reader {
    Ws(ws::Reader),
    Pipe(BufReader<ChildStdout>),
}

pub enum Writer {
    Ws(ws::Writer),
    Pipe(ChildStdin),
}

impl Reader {
    /// The next message; `None` when the browser closed the channel.
    pub async fn next(&mut self) -> io::Result<Option<Incoming>> {
        match self {
            Self::Ws(r) => Ok(match r.next().await? {
                Some(ws::Message::Text(t)) => Some(Incoming::Text(t)),
                Some(ws::Message::Ping(p)) => Some(Incoming::Ping(p)),
                Some(ws::Message::Close) | None => None,
            }),
            Self::Pipe(r) => {
                let mut buf = Vec::new();
                if r.read_until(0, &mut buf).await? == 0 {
                    return Ok(None);
                }
                if buf.last() == Some(&0) {
                    buf.pop();
                }
                String::from_utf8(buf).map(|t| Some(Incoming::Text(t))).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "DevTools sent invalid UTF-8"))
            }
        }
    }
}

impl Writer {
    pub async fn send(&mut self, text: &str) -> io::Result<()> {
        match self {
            Self::Ws(w) => w.send_text(text).await,
            Self::Pipe(w) => {
                w.write_all(text.as_bytes()).await?;
                w.write_all(&[0]).await?;
                w.flush().await
            }
        }
    }

    pub async fn pong(&mut self, payload: &[u8]) -> io::Result<()> {
        match self {
            Self::Ws(w) => w.send_pong(payload).await,
            Self::Pipe(_) => Ok(()),
        }
    }

    pub async fn close(&mut self) -> io::Result<()> {
        match self {
            Self::Ws(w) => w.send_close().await,
            Self::Pipe(w) => w.shutdown().await,
        }
    }
}
