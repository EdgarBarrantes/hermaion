//! Lenient handling of HTTP/1 head bytes. Everything here works on the raw bytes so that
//! order, case and odd spacing survive: a head is only changed line by line where asked.

/// Index just past the blank line that ends a head, searching from `from`.
pub fn end_of_head(buf: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while let Some(p) = memchr::memchr(b'\n', &buf[i..]) {
        let nl = i + p;
        match buf.get(nl + 1) {
            Some(b'\n') => return Some(nl + 2),
            Some(b'\r') if buf.get(nl + 2) == Some(&b'\n') => return Some(nl + 3),
            _ => i = nl + 1,
        }
    }
    None
}

fn trim(mut s: &[u8]) -> &[u8] {
    while let [b' ' | b'\t' | b'\r' | b'\n', rest @ ..] = s {
        s = rest;
    }
    while let [rest @ .., b' ' | b'\t' | b'\r' | b'\n'] = s {
        s = rest;
    }
    s
}

/// The start line without its line ending.
pub fn start_line(head: &[u8]) -> &[u8] {
    let end = memchr::memchr(b'\n', head).unwrap_or(head.len());
    let line = &head[..end];
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// `(method, target, version)` of a request line.
pub fn request_line(head: &[u8]) -> Option<(&str, &str, &str)> {
    let line = std::str::from_utf8(start_line(head)).ok()?;
    let (method, rest) = line.split_once(' ')?;
    let (target, version) = rest.rsplit_once(' ').unwrap_or((rest, "HTTP/1.0"));
    if method.is_empty() || target.is_empty() {
        return None;
    }
    Some((method, target, version))
}

/// Status code of a status line.
pub fn status_code(head: &[u8]) -> Option<u16> {
    let line = start_line(head);
    if !line.starts_with(b"HTTP/") {
        return None;
    }
    let code = line
        .split(|&b| b == b' ')
        .filter(|s| !s.is_empty())
        .nth(1)?;
    // Three digits and nothing else: `+200` or `2000` is not a status every reader agrees on.
    if code.len() != 3 || !code.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(code).ok()?.parse().ok()
}

/// "1.0", "1.1" or "2".
pub fn version_short(version: &str) -> &'static str {
    match version {
        "HTTP/1.0" => "1.0",
        "HTTP/2" | "HTTP/2.0" => "2",
        _ => "1.1",
    }
}

/// Header lines as `(name, trimmed value)`, in order.
pub fn headers(head: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    head.split(|&b| b == b'\n').skip(1).filter_map(|line| {
        let colon = memchr::memchr(b':', line)?;
        Some((&line[..colon], trim(&line[colon + 1..])))
    })
}

pub fn values<'a>(head: &'a [u8], name: &'a str) -> impl Iterator<Item = &'a [u8]> {
    headers(head)
        .filter(move |(n, _)| trim(n).eq_ignore_ascii_case(name.as_bytes()))
        .map(|(_, v)| v)
}

pub fn value<'a>(head: &'a [u8], name: &'a str) -> Option<&'a [u8]> {
    values(head, name).next()
}

/// True if any value of the header contains `token` in its comma separated list.
pub fn has_token(head: &[u8], name: &str, token: &str) -> bool {
    values(head, name).any(|v| {
        v.split(|&b| b == b',')
            .any(|t| trim(t).eq_ignore_ascii_case(token.as_bytes()))
    })
}

fn lines(head: &[u8]) -> impl Iterator<Item = &[u8]> {
    head.split_inclusive(|&b| b == b'\n')
}

fn line_is(line: &[u8], name: &str) -> bool {
    memchr::memchr(b':', line)
        .is_some_and(|c| trim(&line[..c]).eq_ignore_ascii_case(name.as_bytes()))
}

pub fn remove(head: &[u8], names: &[&str]) -> Vec<u8> {
    let mut out = Vec::with_capacity(head.len());
    for (i, line) in lines(head).enumerate() {
        if i == 0 || !names.iter().any(|n| line_is(line, n)) {
            out.extend_from_slice(line);
        }
    }
    out
}

/// Replace the first occurrence in place (dropping later ones), or append.
pub fn set(head: &[u8], name: &str, value: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(head.len() + name.len() + value.len() + 4);
    let mut done = false;
    for (i, line) in lines(head).enumerate() {
        if i > 0 && line_is(line, name) {
            if !done {
                let colon = memchr::memchr(b':', line).unwrap_or(line.len());
                out.extend_from_slice(&line[..colon]);
                out.extend_from_slice(b": ");
                out.extend_from_slice(value.as_bytes());
                out.extend_from_slice(b"\r\n");
                done = true;
            }
        } else if i > 0 && !done && trim(line).is_empty() {
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(b": ");
            out.extend_from_slice(value.as_bytes());
            out.extend_from_slice(b"\r\n");
            out.extend_from_slice(line);
            done = true;
        } else {
            out.extend_from_slice(line);
        }
    }
    out
}

/// Swap the request target and/or version, keeping the method and every header.
pub fn with_request_line(head: &[u8], target: &str, version: Option<&str>) -> Vec<u8> {
    let Some((method, _, old_version)) = request_line(head) else {
        return head.to_vec();
    };
    let rest = memchr::memchr(b'\n', head).map_or(&[][..], |p| &head[p + 1..]);
    let mut out = format!("{method} {target} {}\r\n", version.unwrap_or(old_version)).into_bytes();
    out.extend_from_slice(rest);
    out
}

/// The length a head announces.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Length {
    None,
    One(u64),
    /// Not a plain decimal number.
    Invalid,
    /// Several that differ.
    Conflict,
}

/// What a head says about where its message ends, read as leniently as any peer might:
/// see the framing rule at the top of `h1.rs`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scan {
    /// `Transfer-Encoding` lines found.
    pub te_lines: u32,
    /// One of them lists `chunked`.
    pub chunked: bool,
    /// Each of them is exactly `chunked`.
    pub te_plain: bool,
    pub length: Length,
    /// Something a strict reader and a lenient one take differently: a bare LF or CR, a
    /// line that starts with whitespace, a name that is not a plain token directly before
    /// its colon, a line without a colon, or no blank line at the end.
    pub odd: bool,
}

fn is_token(name: &[u8]) -> bool {
    !name.is_empty()
        && name
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(b))
}

/// Find the framing headers the way the most lenient reader would: lines end at CRLF, at a
/// bare LF and at a bare CR; whitespace and control bytes around a name do not hide it; a
/// folded line counts as a header of its own.
pub fn scan(head: &[u8]) -> Scan {
    let mut s = Scan {
        te_lines: 0,
        chunked: false,
        te_plain: true,
        length: Length::None,
        odd: false,
    };
    let mut rest = head;
    let mut first = true;
    let mut ended = false;
    while !rest.is_empty() {
        let line = match memchr::memchr2(b'\r', b'\n', rest) {
            None => {
                s.odd = true;
                std::mem::take(&mut rest)
            }
            Some(i) => {
                let crlf = rest[i] == b'\r' && rest.get(i + 1) == Some(&b'\n');
                s.odd |= !crlf;
                let line = &rest[..i];
                rest = &rest[i + if crlf { 2 } else { 1 }..];
                line
            }
        };
        if std::mem::take(&mut first) {
            continue;
        }
        if line.is_empty() {
            ended = true;
            break;
        }
        let Some(colon) = memchr::memchr(b':', line) else {
            s.odd = true;
            continue;
        };
        let name = &line[..colon];
        s.odd |= !is_token(name);
        let mut bare = name;
        while let [b, tail @ ..] = bare
            && *b <= b' '
        {
            bare = tail;
        }
        while let [start @ .., b] = bare
            && *b <= b' '
        {
            bare = start;
        }
        let value = trim(&line[colon + 1..]);
        if bare.eq_ignore_ascii_case(b"transfer-encoding") {
            s.te_lines += 1;
            s.te_plain &= value.eq_ignore_ascii_case(b"chunked");
            s.chunked |= value
                .split(|&b| b == b',')
                .any(|t| trim(t).eq_ignore_ascii_case(b"chunked"));
        } else if bare.eq_ignore_ascii_case(b"content-length") {
            let n = (!value.is_empty() && value.iter().all(u8::is_ascii_digit))
                .then(|| std::str::from_utf8(value).ok()?.parse::<u64>().ok())
                .flatten();
            s.length = match (s.length, n) {
                (Length::Invalid, _) | (_, None) => Length::Invalid,
                (Length::None, Some(n)) => Length::One(n),
                (Length::One(m), Some(n)) if m == n => Length::One(n),
                _ => Length::Conflict,
            };
        }
    }
    s.odd |= !ended || !rest.is_empty();
    s
}

/// Split a message the user edited into head and body without changing a byte: the head
/// ends after the first blank line, and without one the whole message is head.
pub fn split_as_given(raw: &[u8]) -> (Vec<u8>, Vec<u8>) {
    match end_of_head(raw, 0) {
        Some(end) => (raw[..end].to_vec(), raw[end..].to_vec()),
        None => (raw.to_vec(), Vec::new()),
    }
}

/// For text typed by a model (the MCP tools): split head from body and, if every CRLF was
/// typed as LF, put the CRLFs back in the head. Never used on a message forwarded from
/// Intercept, which goes out as given (`split_as_given`).
pub fn split_edited(raw: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let (mut head, body) = match end_of_head(raw, 0) {
        Some(end) => (raw[..end].to_vec(), raw[end..].to_vec()),
        None => {
            let mut h = raw.to_vec();
            while h.last().is_some_and(|&b| b == b'\n' || b == b'\r') {
                h.pop();
            }
            h.extend_from_slice(b"\r\n\r\n");
            (h, Vec::new())
        }
    };
    if memchr::memmem::find(&head, b"\r\n").is_none() {
        let mut fixed = Vec::with_capacity(head.len() + 32);
        for &b in &head {
            if b == b'\n' {
                fixed.push(b'\r');
            }
            fixed.push(b);
        }
        head = fixed;
    }
    (head, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: &[u8] = b"GET /a HTTP/1.1\r\nHost: x\r\nX-Aa: 1\r\nx-aa: 2\r\n\r\n";

    #[test]
    fn edits_keep_order_and_case() {
        assert_eq!(values(H, "X-AA").collect::<Vec<_>>(), [b"1", b"2"]);
        assert_eq!(
            remove(H, &["host"]),
            b"GET /a HTTP/1.1\r\nX-Aa: 1\r\nx-aa: 2\r\n\r\n"
        );
        assert_eq!(
            set(H, "x-aa", "3"),
            b"GET /a HTTP/1.1\r\nHost: x\r\nX-Aa: 3\r\n\r\n"
        );
        assert_eq!(
            set(H, "New", "v"),
            [&H[..H.len() - 2], b"New: v\r\n\r\n"].concat()
        );
        assert_eq!(end_of_head(H, 0), Some(H.len()));
        let (h, b) = split_edited(b"GET / HTTP/1.1\nHost: y\n\nbody\n");
        assert_eq!(h, b"GET / HTTP/1.1\r\nHost: y\r\n\r\n");
        assert_eq!(b, b"body\n");
    }

    #[test]
    fn edited_bytes_are_split_and_never_changed() {
        for raw in [
            &b"GET / HTTP/1.1\nHost: y\n\nbody\n"[..],
            b"GET / HTTP/1.1\r\nHost: y",
            b"GET / HTTP/1.1\nHost: y\n",
            b"POST / HTTP/1.1\r\nContent-Length: 1\nTransfer-Encoding: gzip\r\n\r\nabc",
            b"",
        ] {
            let (h, b) = split_as_given(raw);
            assert_eq!([&h[..], &b[..]].concat(), raw);
        }
        assert_eq!(split_as_given(b"A\n\nb").1, b"b");
        assert_eq!(split_as_given(b"A\nB: c").1, b"");
    }

    #[test]
    fn status_is_three_digits() {
        assert_eq!(status_code(b"HTTP/1.1 200 OK\r\n\r\n"), Some(200));
        assert_eq!(status_code(b"HTTP/1.1  204\r\n\r\n"), Some(204));
        for bad in ["+200", "2000", "20", "0", "65536", "2e2", ""] {
            assert_eq!(
                status_code(format!("HTTP/1.1 {bad} x\r\n\r\n").as_bytes()),
                None
            );
        }
    }

    fn scanned(headers: &str) -> Scan {
        scan(format!("GET / HTTP/1.1\r\n{headers}\r\n\r\n").as_bytes())
    }

    #[test]
    fn scan_reads_framing_headers_leniently_and_says_when_it_had_to() {
        let s = scanned("Host: x\r\nContent-Length: 5");
        assert_eq!((s.length, s.te_lines, s.odd), (Length::One(5), 0, false));
        let s = scanned("Transfer-Encoding: Chunked");
        assert!(s.chunked && s.te_plain && !s.odd && s.te_lines == 1);
        let s = scanned("Transfer-Encoding: gzip, chunked");
        assert!(s.chunked && !s.te_plain && !s.odd);
        let s = scanned("Transfer-Encoding: xchunked");
        assert!(!s.chunked && !s.te_plain);
        // Hidden from a strict reader, found here, and flagged.
        for hidden in [
            "Content-Length : 5",
            "X: a\r\n Content-Length: 5",
            "X: a\nContent-Length: 5",
            "X: a\rContent-Length: 5",
            "\tContent-Length\t: 5",
            "Content-Length\x00: 5",
        ] {
            let s = scanned(hidden);
            assert_eq!((s.length, s.odd), (Length::One(5), true), "{hidden:?}");
        }
        for (value, expect) in [
            ("5\r\nContent-Length: 5", Length::One(5)),
            ("5\r\nContent-Length: 6", Length::Conflict),
            ("+5", Length::Invalid),
            ("5, 5", Length::Invalid),
            ("0x5", Length::Invalid),
            ("-1", Length::Invalid),
            ("", Length::Invalid),
            ("99999999999999999999999", Length::Invalid),
            ("abc\r\nContent-Length: 5", Length::Invalid),
        ] {
            let s = scanned(&format!("Content-Length: {value}"));
            assert_eq!(s.length, expect, "{value:?}");
        }
        assert!(scanned("no colon here").odd);
        assert!(scan(b"GET / HTTP/1.1\r\nHost: x").odd);
        assert!(scan(b"GET / HTTP/1.1\nHost: x\n\n").odd);
        assert!(!scanned("X-Fine_1.2~: ok").odd);
    }
}
