//! HTTP/1 message framing: read heads and bodies, write them back.

use std::io;

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::head;

const MAX_HEAD: usize = 256 * 1024;
const MAX_CHUNK_READ: usize = 64 * 1024;

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

fn eof(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, msg.to_string())
}

/// Read one head, consuming nothing past its blank line. `None` on a clean end of stream.
pub async fn read_head<R: AsyncBufRead + Unpin>(r: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut acc: Vec<u8> = Vec::new();
    loop {
        let buf = r.fill_buf().await?;
        if buf.is_empty() {
            return if acc.is_empty() {
                Ok(None)
            } else {
                Err(eof("connection closed inside a message head"))
            };
        }
        let before = acc.len();
        acc.extend_from_slice(buf);
        let got = buf.len();
        if let Some(end) = head::end_of_head(&acc, before.saturating_sub(3)) {
            r.consume(end - before);
            acc.truncate(end);
            return Ok(Some(acc));
        }
        r.consume(got);
        if acc.len() > MAX_HEAD {
            return Err(bad("message head too large"));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Framing {
    Empty,
    Length(u64),
    Chunked,
    UntilClose,
}

fn content_length(h: &[u8]) -> io::Result<Option<u64>> {
    let mut found = None;
    for v in head::values(h, "content-length") {
        let n: u64 = std::str::from_utf8(v)
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| bad("invalid Content-Length"))?;
        if found.is_some_and(|f| f != n) {
            return Err(bad("conflicting Content-Length headers"));
        }
        found = Some(n);
    }
    Ok(found)
}

pub fn request_framing(h: &[u8]) -> io::Result<Framing> {
    if head::has_token(h, "transfer-encoding", "chunked") {
        return Ok(Framing::Chunked);
    }
    Ok(match content_length(h)? {
        Some(0) | None => Framing::Empty,
        Some(n) => Framing::Length(n),
    })
}

pub fn response_framing(method: &str, status: u16, h: &[u8]) -> io::Result<Framing> {
    if method.eq_ignore_ascii_case("HEAD") || status < 200 || status == 204 || status == 304 {
        return Ok(Framing::Empty);
    }
    if head::value(h, "transfer-encoding").is_some() {
        return Ok(if head::has_token(h, "transfer-encoding", "chunked") {
            Framing::Chunked
        } else {
            Framing::UntilClose
        });
    }
    Ok(match content_length(h)? {
        Some(0) => Framing::Empty,
        Some(n) => Framing::Length(n),
        None => Framing::UntilClose,
    })
}

#[derive(Debug)]
pub enum Piece {
    Data(Vec<u8>),
    /// Trailer lines of a chunked body, without the final blank line.
    Trailers(Vec<u8>),
}

/// Incremental body reader that removes chunked framing.
#[derive(Debug)]
pub struct BodyReader {
    framing: Framing,
    /// Bytes left in the current chunk, or in the whole body for `Length`.
    left: u64,
    done: bool,
}

impl BodyReader {
    pub fn new(framing: Framing) -> Self {
        let left = match framing {
            Framing::Length(n) => n,
            _ => 0,
        };
        BodyReader {
            framing,
            left,
            done: framing == Framing::Empty,
        }
    }

    pub async fn next<R: AsyncBufRead + Unpin>(&mut self, r: &mut R) -> io::Result<Option<Piece>> {
        if self.done {
            return Ok(None);
        }
        match self.framing {
            Framing::Empty => Ok(None),
            Framing::UntilClose => {
                // Many TLS servers end such a body without close_notify.
                let data = match take(r, MAX_CHUNK_READ as u64).await {
                    Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Vec::new(),
                    other => other?,
                };
                if data.is_empty() {
                    self.done = true;
                    return Ok(None);
                }
                Ok(Some(Piece::Data(data)))
            }
            Framing::Length(_) => {
                let data = take(r, self.left).await?;
                if data.is_empty() {
                    return Err(eof("body shorter than Content-Length"));
                }
                self.left -= data.len() as u64;
                self.done = self.left == 0;
                Ok(Some(Piece::Data(data)))
            }
            Framing::Chunked => {
                if self.left == 0 {
                    let line = read_line(r).await?;
                    let size = std::str::from_utf8(&line)
                        .ok()
                        .and_then(|l| u64::from_str_radix(l.split(';').next()?.trim(), 16).ok())
                        .ok_or_else(|| bad("invalid chunk size"))?;
                    if size == 0 {
                        let mut trailers = Vec::new();
                        loop {
                            let line = read_line(r).await?;
                            if line == b"\r\n" || line == b"\n" {
                                break;
                            }
                            trailers.extend_from_slice(&line);
                            if trailers.len() > MAX_HEAD {
                                return Err(bad("trailers too large"));
                            }
                        }
                        self.done = true;
                        return Ok((!trailers.is_empty()).then_some(Piece::Trailers(trailers)));
                    }
                    self.left = size;
                }
                let data = take(r, self.left).await?;
                if data.is_empty() {
                    return Err(eof("connection closed inside a chunk"));
                }
                self.left -= data.len() as u64;
                if self.left == 0 {
                    read_line(r).await?;
                }
                Ok(Some(Piece::Data(data)))
            }
        }
    }
}

async fn take<R: AsyncBufRead + Unpin>(r: &mut R, max: u64) -> io::Result<Vec<u8>> {
    let buf = r.fill_buf().await?;
    let n = (buf.len() as u64).min(max) as usize;
    let out = buf[..n].to_vec();
    r.consume(n);
    Ok(out)
}

async fn read_line<R: AsyncBufRead + Unpin>(r: &mut R) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    r.take(MAX_HEAD as u64).read_until(b'\n', &mut line).await?;
    if line.last() != Some(&b'\n') {
        return Err(eof("connection closed inside chunked framing"));
    }
    Ok(line)
}

/// Write one piece of body with the given framing and flush, so streams stay live.
pub async fn write_data<W: AsyncWrite + Unpin>(
    w: &mut W,
    data: &[u8],
    chunked: bool,
) -> io::Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    if chunked {
        w.write_all(format!("{:x}\r\n", data.len()).as_bytes())
            .await?;
        w.write_all(data).await?;
        w.write_all(b"\r\n").await?;
    } else {
        w.write_all(data).await?;
    }
    w.flush().await
}

pub async fn write_end<W: AsyncWrite + Unpin>(
    w: &mut W,
    trailers: &[u8],
    chunked: bool,
) -> io::Result<()> {
    if chunked {
        w.write_all(b"0\r\n").await?;
        w.write_all(trailers).await?;
        w.write_all(b"\r\n").await?;
    }
    w.flush().await
}

/// A whole message whose body is already in memory, framed as its head says.
/// Not for responses that have no body (HEAD, 204, 304): write only their head.
pub async fn write_message<W: AsyncWrite + Unpin>(
    w: &mut W,
    h: &[u8],
    body: &[u8],
) -> io::Result<()> {
    let chunked = head::has_token(h, "transfer-encoding", "chunked");
    w.write_all(h).await?;
    write_data(w, body, chunked).await?;
    write_end(w, b"", chunked).await
}
