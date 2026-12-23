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
    let mut acc = Vec::new();
    Ok(read_head_into(r, &mut acc).await?.then_some(acc))
}

/// `read_head` into a buffer the caller keeps, so that what arrived before an error or a
/// timeout can still be reported. `false` on a clean end of stream.
pub async fn read_head_into<R: AsyncBufRead + Unpin>(
    r: &mut R,
    acc: &mut Vec<u8>,
) -> io::Result<bool> {
    loop {
        let buf = r.fill_buf().await?;
        if buf.is_empty() {
            return if acc.is_empty() {
                Ok(false)
            } else {
                Err(eof("connection closed inside a message head"))
            };
        }
        let before = acc.len();
        acc.extend_from_slice(buf);
        let got = buf.len();
        if let Some(end) = head::end_of_head(acc, before.saturating_sub(3)) {
            r.consume(end - before);
            acc.truncate(end);
            return Ok(true);
        }
        r.consume(got);
        if acc.len() > MAX_HEAD {
            return Err(bad("message head too large (over 256 KiB)"));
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

/// How Hermaion reads a message, and whether another reader could see its end elsewhere.
/// The rule is at the top of `h1.rs`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plan {
    pub framing: Framing,
    /// The connections that carried this message are not used again.
    pub ambiguous: bool,
}

fn length(s: &head::Scan) -> io::Result<Option<u64>> {
    match s.length {
        head::Length::None => Ok(None),
        head::Length::One(n) => Ok(Some(n)),
        head::Length::Invalid => Err(bad("invalid Content-Length")),
        head::Length::Conflict => Err(bad("conflicting Content-Length headers")),
    }
}

/// A transfer coding that is not the single word `chunked`, or any beside a length.
fn te_unclear(s: &head::Scan, length: Option<u64>) -> bool {
    s.te_lines > 0 && (!s.te_plain || s.te_lines > 1 || length.is_some())
}

/// A request is read by its most lenient meaning and forwarded as it came; the error is
/// for a length Hermaion cannot read at all.
pub fn request_plan(h: &[u8]) -> io::Result<Plan> {
    let s = head::scan(h);
    let length = length(&s)?;
    let framing = match length {
        _ if s.chunked => Framing::Chunked,
        Some(0) | None => Framing::Empty,
        Some(n) => Framing::Length(n),
    };
    Ok(Plan {
        framing,
        ambiguous: s.odd || te_unclear(&s, length),
    })
}

/// A response is read by the meaning that ends first among those a client could take, and
/// refused when a client could end it before Hermaion does.
pub fn response_plan(method: &str, status: u16, h: &[u8]) -> io::Result<Plan> {
    let s = head::scan(h);
    if method.eq_ignore_ascii_case("HEAD") || status < 200 || status == 204 || status == 304 {
        return Ok(Plan {
            framing: Framing::Empty,
            ambiguous: s.odd,
        });
    }
    let length = length(&s)?;
    let unclear = te_unclear(&s, length);
    if s.chunked {
        // Every client takes a plain `chunked` over a length. Anything less plain, and one
        // client reads chunks while another counts the length.
        if length.is_some() && (s.odd || !s.te_plain || s.te_lines > 1) {
            return Err(bad(
                "ambiguous response framing: a Content-Length beside a Transfer-Encoding that not every client reads as chunked",
            ));
        }
        return Ok(Plan {
            framing: Framing::Chunked,
            ambiguous: s.odd || unclear,
        });
    }
    Ok(match length {
        Some(0) => Plan {
            framing: Framing::Empty,
            ambiguous: s.odd || unclear,
        },
        Some(n) => Plan {
            framing: Framing::Length(n),
            ambiguous: s.odd || unclear,
        },
        None => Plan {
            framing: Framing::UntilClose,
            ambiguous: true,
        },
    })
}

pub fn request_framing(h: &[u8]) -> io::Result<Framing> {
    request_plan(h).map(|p| p.framing)
}

pub fn response_framing(method: &str, status: u16, h: &[u8]) -> io::Result<Framing> {
    response_plan(method, status, h).map(|p| p.framing)
}

/// Whether `body` is exactly one well formed chunked body, with nothing after it.
pub fn is_whole_chunked(mut body: &[u8]) -> bool {
    use futures_util::FutureExt;
    let mut reader = BodyReader::new(Framing::Chunked);
    loop {
        // Reading from a slice never waits.
        match reader.next(&mut body).now_or_never() {
            Some(Ok(Some(_))) if !reader.done => {}
            Some(Ok(_)) => return reader.done && body.is_empty(),
            _ => return false,
        }
    }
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
                    let size = chunk_size(&read_line(r).await?)?;
                    if size == 0 {
                        let mut trailers = Vec::new();
                        loop {
                            let line = read_line(r).await?;
                            if line == b"\r\n" {
                                break;
                            }
                            if !line.ends_with(b"\r\n") {
                                return Err(bad("invalid chunked trailer: a line without CRLF"));
                            }
                            trailers.extend_from_slice(&line);
                            if trailers.len() > MAX_HEAD {
                                return Err(bad("chunked trailers too large"));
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
                    // Exactly CRLF: bytes dropped here would be gone from what is sent on.
                    let mut end = [0u8; 2];
                    r.read_exact(&mut end)
                        .await
                        .map_err(|_| eof("connection closed inside a chunk"))?;
                    if &end != b"\r\n" {
                        return Err(bad("invalid chunked body: chunk data not followed by CRLF"));
                    }
                }
                Ok(Some(Piece::Data(data)))
            }
        }
    }
}

/// The size of a chunk from its line: hex digits, then nothing or an extension. No sign,
/// no `0x`, no leading whitespace, and CRLF at the end.
fn chunk_size(line: &[u8]) -> io::Result<u64> {
    let invalid = || bad("invalid chunk size line");
    let line = line.strip_suffix(b"\r\n").ok_or_else(invalid)?;
    let digits = line.iter().take_while(|b| b.is_ascii_hexdigit()).count();
    let after = &line[digits..];
    // Spaces after the size are tolerated (old servers pad it); anything else must be an
    // extension.
    let padding = after
        .iter()
        .take_while(|&&b| b == b' ' || b == b'\t')
        .count();
    let rest = &after[padding..];
    if digits == 0 || digits > 16 || !(rest.is_empty() || rest[0] == b';') {
        return Err(invalid());
    }
    // Hex digits only, so this is ASCII and cannot carry a sign.
    let digits = std::str::from_utf8(&line[..digits]).map_err(|_| invalid())?;
    u64::from_str_radix(digits, 16).map_err(|_| invalid())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_sizes_are_read_strictly() {
        for (line, size) in [
            ("5\r\n", 5),
            ("0\r\n", 0),
            ("000\r\n", 0),
            ("fF\r\n", 255),
            ("5;ext=1\r\n", 5),
            ("5 ; ext\r\n", 5),
            ("5  \r\n", 5),
            ("ffffffffffffffff\r\n", u64::MAX),
        ] {
            assert_eq!(chunk_size(line.as_bytes()).unwrap(), size, "{line:?}");
        }
        for line in [
            "+5\r\n",
            " 5\r\n",
            "0x5\r\n",
            "5\n",
            "\r\n",
            "5 x\r\n",
            "-1\r\n",
            "5\r\r\n",
            "10000000000000000\r\n",
            "5",
            "g\r\n",
        ] {
            assert!(chunk_size(line.as_bytes()).is_err(), "{line:?}");
        }
    }

    #[test]
    fn whole_chunked_bodies_are_recognised() {
        assert!(is_whole_chunked(b"0\r\n\r\n"));
        assert!(is_whole_chunked(b"5\r\nhello\r\n0\r\nT: 1\r\n\r\n"));
        for bad in [
            &b""[..],
            b"hello",
            b"5\r\nhello\r\n",
            b"5\r\nhello\r\n0\r\n\r\nGET / HTTP/1.1",
            b"5\r\nhelloXX0\r\n\r\n",
            b"0\r\n\n",
        ] {
            assert!(!is_whole_chunked(bad), "{:?}", String::from_utf8_lossy(bad));
        }
    }

    fn req(headers: &str) -> io::Result<Plan> {
        request_plan(format!("POST / HTTP/1.1\r\n{headers}\r\n\r\n").as_bytes())
    }

    fn resp(headers: &str) -> io::Result<Plan> {
        response_plan(
            "GET",
            200,
            format!("HTTP/1.1 200 OK\r\n{headers}\r\n\r\n").as_bytes(),
        )
    }

    fn plan(framing: Framing, ambiguous: bool) -> Plan {
        Plan { framing, ambiguous }
    }

    #[test]
    fn request_plans() {
        use Framing::*;
        assert_eq!(req("Host: x").unwrap(), plan(Empty, false));
        assert_eq!(req("Content-Length: 5").unwrap(), plan(Length(5), false));
        assert_eq!(
            req("Content-Length: 5\r\nContent-Length: 5").unwrap(),
            plan(Length(5), false)
        );
        assert_eq!(
            req("Transfer-Encoding: chunked").unwrap(),
            plan(Chunked, false)
        );
        assert_eq!(req("Content-Length : 5").unwrap(), plan(Length(5), true));
        assert_eq!(
            req("Content-Length: 5\r\nTransfer-Encoding: chunked").unwrap(),
            plan(Chunked, true)
        );
        assert_eq!(
            req("Transfer-Encoding: xchunked\r\nContent-Length: 5").unwrap(),
            plan(Length(5), true)
        );
        assert_eq!(
            req("Transfer-Encoding: identity").unwrap(),
            plan(Empty, true)
        );
        assert_eq!(
            req("Transfer-Encoding: chunked, identity").unwrap(),
            plan(Chunked, true)
        );
        for bad in [
            "Content-Length: +5",
            "Content-Length: 5\r\nContent-Length: 6",
            "Content-Length: 5, 5",
        ] {
            assert!(req(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn response_plans() {
        use Framing::*;
        assert_eq!(resp("Server: x").unwrap(), plan(UntilClose, true));
        assert_eq!(resp("Content-Length: 5").unwrap(), plan(Length(5), false));
        assert_eq!(resp("Content-Length: 0").unwrap(), plan(Empty, false));
        assert_eq!(
            resp("Transfer-Encoding: chunked").unwrap(),
            plan(Chunked, false)
        );
        // The length ends first, and the connection ends with it.
        assert_eq!(
            resp("Transfer-Encoding: gzip\r\nContent-Length: 5").unwrap(),
            plan(Length(5), true)
        );
        assert_eq!(resp("Content-Length : 5").unwrap(), plan(Length(5), true));
        assert_eq!(
            resp("Transfer-Encoding: gzip").unwrap(),
            plan(UntilClose, true)
        );
        assert_eq!(
            resp("Transfer-Encoding: chunked\r\nContent-Length: 5").unwrap(),
            plan(Chunked, true)
        );
        assert_eq!(
            resp("Transfer-Encoding: gzip, chunked").unwrap(),
            plan(Chunked, true)
        );
        for refused in [
            "Transfer-Encoding: chunked, identity\r\nContent-Length: 5",
            "Transfer-Encoding: gzip\r\nTransfer-Encoding: chunked\r\nContent-Length: 5",
            "X: a\nTransfer-Encoding: chunked\r\nContent-Length: 5",
            "X: a\r\n Transfer-Encoding: chunked\r\nContent-Length: 5",
            "Content-Length: 5\r\nContent-Length: 6",
            "Content-Length: +5",
        ] {
            assert!(resp(refused).is_err(), "{refused}");
        }
        let head = b"HTTP/1.1 304 Not Modified\r\nContent-Length: 5\r\n\r\n";
        assert_eq!(response_plan("GET", 304, head).unwrap(), plan(Empty, false));
        assert_eq!(
            response_plan("HEAD", 200, head).unwrap(),
            plan(Empty, false)
        );
    }
}
