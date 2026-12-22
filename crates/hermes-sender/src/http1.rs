//! Reads one HTTP/1.x response into an accumulator that survives cancellation, so a timeout or a
//! reset still leaves the partial data behind.

use crate::message::{head_end_from, parse_head, Head};
use crate::types::{ErrorKind, Exchange, Fail};
use bytes::{Bytes, BytesMut};
use std::io;
use std::time::Instant;
use tokio::io::{AsyncRead, AsyncReadExt};

const MAX_HEAD: usize = 1024 * 1024;
const MAX_INTERIM: usize = 32;
/// Bytes discarded past `max_body` before giving up on the rest.
const DRAIN_LIMIT: u64 = 64 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Accumulator {
    pub head: BytesMut,
    pub body: BytesMut,
    pub trailers: BytesMut,
    pub interim: Vec<Bytes>,
    pub status: Option<u16>,
    pub seen: u64,
    pub truncated: bool,
    pub first_byte: Option<Instant>,
    pub max_body: usize,
    /// Read from the socket and not yet consumed.
    pub buf: BytesMut,
}

impl Accumulator {
    pub fn new(max_body: usize) -> Self {
        Accumulator {
            max_body,
            ..Default::default()
        }
    }

    /// Returns false once enough has been discarded that reading should stop.
    pub fn push_body(&mut self, data: &[u8]) -> bool {
        self.seen += data.len() as u64;
        let room = self.max_body - self.body.len();
        self.body.extend_from_slice(&data[..data.len().min(room)]);
        if data.len() > room {
            self.truncated = true;
        }
        self.seen <= self.max_body as u64 + DRAIN_LIMIT
    }

    pub fn move_into(mut self, ex: &mut Exchange) {
        // A head that never completed is still useful partial data.
        if self.head.is_empty() && self.status.is_none() {
            self.head = std::mem::take(&mut self.buf);
        }
        ex.head = self.head.freeze();
        ex.body = self.body.freeze();
        ex.trailers = self.trailers.freeze();
        ex.interim = self.interim;
        ex.status = self.status;
        ex.truncated = self.truncated;
        ex.body_bytes_seen = self.seen;
        ex.leftover = self.buf.freeze();
    }
}

fn read_error(e: io::Error) -> Fail {
    let kind = if e.kind() == io::ErrorKind::InvalidData {
        ErrorKind::Tls
    } else {
        ErrorKind::Reset
    };
    Fail::new(kind, format!("read failed: {e}"))
}

/// Reads more into `acc.buf`. `Ok(false)` is end of stream.
async fn fill<R: AsyncRead + Unpin>(r: &mut R, acc: &mut Accumulator) -> Result<bool, Fail> {
    acc.buf.reserve(16 * 1024);
    match r.read_buf(&mut acc.buf).await {
        Ok(0) => Ok(false),
        Ok(_) => {
            acc.first_byte.get_or_insert_with(Instant::now);
            Ok(true)
        }
        // TLS peers that close without close_notify.
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(e) => Err(read_error(e)),
    }
}

async fn fill_or_reset<R: AsyncRead + Unpin>(
    r: &mut R,
    acc: &mut Accumulator,
    what: &str,
) -> Result<(), Fail> {
    if fill(r, acc).await? {
        Ok(())
    } else {
        Err(Fail::new(
            ErrorKind::Reset,
            format!("connection closed before {what} was complete"),
        ))
    }
}

/// The next line including its LF.
async fn read_line<R: AsyncRead + Unpin>(
    r: &mut R,
    acc: &mut Accumulator,
) -> Result<BytesMut, Fail> {
    let mut scanned = 0;
    loop {
        if let Some(i) = acc.buf[scanned..].iter().position(|&b| b == b'\n') {
            return Ok(acc.buf.split_to(scanned + i + 1));
        }
        scanned = acc.buf.len();
        if scanned > MAX_HEAD {
            return Err(Fail::new(ErrorKind::Malformed, "line too long"));
        }
        fill_or_reset(r, acc, "the chunked body").await?;
    }
}

fn parse_status(line: &[u8]) -> Option<u16> {
    if !line.starts_with(b"HTTP/") {
        return None;
    }
    let code = line
        .split(|&b| b == b' ')
        .filter(|p| !p.is_empty())
        .nth(1)?;
    if code.len() != 3 || !code.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(code).ok()?.parse().ok()
}

enum Framing {
    None,
    Length(u64),
    Chunked,
    Close,
}

fn framing(method: &[u8], status: u16, head: &Head<'_>) -> Framing {
    if method == b"HEAD"
        || (100..200).contains(&status)
        || status == 204
        || status == 304
        || (method == b"CONNECT" && (200..300).contains(&status))
    {
        return Framing::None;
    }
    let last_coding = head
        .values("transfer-encoding")
        .flat_map(|v| v.split(|&b| b == b','))
        .map(<[u8]>::trim_ascii)
        .filter(|v| !v.is_empty())
        .last();
    if let Some(coding) = last_coding {
        return if coding.eq_ignore_ascii_case(b"chunked") {
            Framing::Chunked
        } else {
            Framing::Close
        };
    }
    // Conflicting lengths: the first one wins. An unreadable one means read to close.
    match head.values("content-length").next() {
        Some(v) if !v.is_empty() && v.iter().all(u8::is_ascii_digit) => std::str::from_utf8(v)
            .ok()
            .and_then(|s| s.parse().ok())
            .map_or(Framing::Close, Framing::Length),
        _ => Framing::Close,
    }
}

async fn read_head<R: AsyncRead + Unpin>(r: &mut R, acc: &mut Accumulator) -> Result<(), Fail> {
    let mut scanned = 0;
    loop {
        // Fail fast on something that is clearly not HTTP.
        let n = acc.buf.len().min(5);
        if acc.buf[..n] != b"HTTP/"[..n] {
            return Err(Fail::new(
                ErrorKind::Malformed,
                "response does not start with HTTP/",
            ));
        }
        if let Some(end) = head_end_from(&acc.buf, scanned) {
            acc.head = acc.buf.split_to(end);
            return Ok(());
        }
        scanned = acc.buf.len();
        if scanned > MAX_HEAD {
            return Err(Fail::new(ErrorKind::Malformed, "response head too large"));
        }
        if !fill(r, acc).await? {
            let message = if acc.buf.is_empty() {
                "connection closed without a response"
            } else {
                "connection closed before the response head was complete"
            };
            return Err(Fail::new(ErrorKind::Reset, message));
        }
    }
}

/// Moves up to `left` body bytes out of the buffer. Returns false to stop reading.
fn take_body(acc: &mut Accumulator, left: &mut u64) -> bool {
    let n = (acc.buf.len() as u64).min(*left) as usize;
    let data = acc.buf.split_to(n);
    *left -= n as u64;
    acc.push_body(&data)
}

async fn read_chunked<R: AsyncRead + Unpin>(r: &mut R, acc: &mut Accumulator) -> Result<(), Fail> {
    loop {
        let line = read_line(r, acc).await?;
        let size = line[..]
            .split(|&b| b == b';')
            .next()
            .unwrap_or_default()
            .trim_ascii();
        let mut left = std::str::from_utf8(size)
            .ok()
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|s| u64::from_str_radix(s, 16).ok())
            .ok_or_else(|| Fail::new(ErrorKind::Malformed, "bad chunk size"))?;
        if left == 0 {
            break;
        }
        while left > 0 {
            if acc.buf.is_empty() {
                fill_or_reset(r, acc, "the chunked body").await?;
            }
            if !take_body(acc, &mut left) {
                return Ok(());
            }
        }
        let end = read_line(r, acc).await?;
        if !matches!(&end[..], b"\r\n" | b"\n") {
            return Err(Fail::new(
                ErrorKind::Malformed,
                "chunk data not followed by a line end",
            ));
        }
    }
    // Trailers, up to the empty line. Some servers close right after the last chunk.
    loop {
        if acc.buf.is_empty() && !fill(r, acc).await? {
            return Ok(());
        }
        let line = read_line(r, acc).await?;
        if matches!(&line[..], b"\r\n" | b"\n") {
            return Ok(());
        }
        if acc.trailers.len() + line.len() > MAX_HEAD {
            return Err(Fail::new(ErrorKind::Malformed, "trailers too large"));
        }
        acc.trailers.extend_from_slice(&line);
    }
}

pub(crate) async fn read_response<R: AsyncRead + Unpin>(
    r: &mut R,
    acc: &mut Accumulator,
    method: &[u8],
) -> Result<(), Fail> {
    let framing = loop {
        read_head(r, acc).await?;
        let head = parse_head(&acc.head);
        let status = parse_status(head.start_line)
            .ok_or_else(|| Fail::new(ErrorKind::Malformed, "bad status line"))?;
        acc.status = Some(status);
        if (100..200).contains(&status) && status != 101 {
            if acc.interim.len() >= MAX_INTERIM {
                return Err(Fail::new(
                    ErrorKind::Malformed,
                    "too many interim responses",
                ));
            }
            let interim = std::mem::take(&mut acc.head).freeze();
            acc.interim.push(interim);
            acc.status = None;
            continue;
        }
        break framing(method, status, &head);
    };
    match framing {
        Framing::None => {}
        Framing::Length(mut left) => {
            while left > 0 {
                if acc.buf.is_empty() {
                    fill_or_reset(r, acc, "the body").await?;
                }
                if !take_body(acc, &mut left) {
                    break;
                }
            }
        }
        Framing::Chunked => read_chunked(r, acc).await?,
        Framing::Close => loop {
            let data = acc.buf.split();
            let keep_going = acc.push_body(&data);
            if !keep_going || !fill(r, acc).await? {
                break;
            }
        },
    }
    Ok(())
}
