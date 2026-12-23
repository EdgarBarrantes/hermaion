//! Byte-level helpers for raw messages. Nothing here converts to text or normalises.

/// Index just past the blank line that ends the head. Bare LF line endings are accepted.
pub(crate) fn head_end(raw: &[u8]) -> Option<usize> {
    head_end_from(raw, 0)
}

/// As [`head_end`], resuming a scan: `from` is how far the buffer has already been searched.
pub(crate) fn head_end_from(raw: &[u8], from: usize) -> Option<usize> {
    let mut i = from.saturating_sub(2);
    while i < raw.len() {
        if raw[i] == b'\n' {
            match raw.get(i + 1) {
                Some(b'\n') => return Some(i + 2),
                Some(b'\r') if raw.get(i + 2) == Some(&b'\n') => return Some(i + 3),
                _ => {}
            }
        }
        i += 1;
    }
    None
}

/// Splits into head (including the blank line) and body. Without a blank line it is all head.
pub fn split_message(raw: &[u8]) -> (&[u8], &[u8]) {
    raw.split_at(head_end(raw).unwrap_or(raw.len()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header<'a> {
    /// Everything before the first colon, untouched (may carry whitespace).
    pub name: &'a [u8],
    /// After the colon, with surrounding spaces and tabs trimmed.
    pub value: &'a [u8],
    /// The whole line including its line ending.
    pub raw: &'a [u8],
    /// False for lines without a colon; `name` is then the whole line.
    pub has_colon: bool,
}

impl Header<'_> {
    /// Case-insensitive name match, ignoring whitespace around the name.
    pub fn is(&self, name: &str) -> bool {
        self.has_colon && self.name.trim_ascii().eq_ignore_ascii_case(name.as_bytes())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head<'a> {
    /// First line without its line ending.
    pub start_line: &'a [u8],
    /// In order, duplicates kept.
    pub headers: Vec<Header<'a>>,
}

impl<'a> Head<'a> {
    /// Values of every header with this name, in order.
    pub fn values<'s>(&'s self, name: &'s str) -> impl Iterator<Item = &'a [u8]> + 's {
        self.headers
            .iter()
            .filter(move |h| h.is(name))
            .map(|h| h.value)
    }
}

fn strip_eol(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// Parses a head (or a whole message; parsing stops at the blank line).
pub fn parse_head(head: &[u8]) -> Head<'_> {
    let mut lines = head.split_inclusive(|&b| b == b'\n');
    let start_line = lines.next().map(strip_eol).unwrap_or_default();
    let mut headers = Vec::new();
    for raw in lines {
        let line = strip_eol(raw);
        if line.is_empty() {
            break;
        }
        let header = match line.iter().position(|&b| b == b':') {
            Some(i) => Header {
                name: &line[..i],
                value: line[i + 1..].trim_ascii(),
                raw,
                has_colon: true,
            },
            None => Header {
                name: line,
                value: &[],
                raw,
                has_colon: false,
            },
        };
        headers.push(header);
    }
    Head {
        start_line,
        headers,
    }
}

/// Judged as loosely as any parser might: every control byte but the tab may end a line, and
/// in what stands before a colon only the letters count.
fn may_have_transfer_encoding(head: &[u8]) -> bool {
    let first_line = head.iter().position(|&b| b == b'\n').map_or(0, |i| i + 1);
    head[first_line..]
        .split(|&b| matches!(b, b'\r' | b'\n' | 0x0b | 0x0c))
        .any(|line| {
            let name = line.split(|&b| b == b':').next().unwrap_or_default();
            let letters: Vec<u8> = name
                .iter()
                .filter(|b| b.is_ascii_alphabetic())
                .map(u8::to_ascii_lowercase)
                .collect();
            letters.windows(16).any(|w| w == b"transferencoding")
        })
}

/// Makes `Content-Length` match the body, changing nothing else.
///
/// * A request with anything that some parser might take for a `Transfer-Encoding` header
///   (odd spacing, control bytes, a missing colon, a bare CR before it) is returned unchanged,
///   `Content-Length` included: request smuggling needs the two to disagree.
/// * The first `Content-Length` line has its value replaced; later duplicates stay as given.
/// * If that line is folded (the next one starts with a space or a tab, so its value goes on
///   there) the request is returned unchanged.
/// * With none, one is added as the last header if the body is not empty, or the method is
///   POST, PUT or PATCH.
/// * A request with no blank line after the headers is returned unchanged.
pub fn update_content_length(raw: &[u8]) -> Vec<u8> {
    let Some(end) = head_end(raw) else {
        return raw.to_vec();
    };
    let body_len = raw.len() - end;
    let head = parse_head(&raw[..end]);
    if may_have_transfer_encoding(&raw[..end]) {
        return raw.to_vec();
    }
    let length = body_len.to_string();

    if let Some(h) = head.headers.iter().find(|h| h.is("content-length")) {
        // `raw` sub-slices `raw`, so its offset gives the line position.
        let line_start = h.raw.as_ptr() as usize - raw.as_ptr() as usize;
        let next = raw[..end].get(line_start + h.raw.len());
        if matches!(next, Some(b' ' | b'\t')) {
            return raw.to_vec();
        }
        let line = strip_eol(h.raw);
        let colon = h.name.len();
        let ws = line[colon + 1..]
            .iter()
            .take_while(|&&b| b == b' ' || b == b'\t')
            .count();
        let value_start = line_start + colon + 1 + ws;
        let value_end = line_start + line.len();
        let mut out = Vec::with_capacity(raw.len() + length.len());
        out.extend_from_slice(&raw[..value_start]);
        out.extend_from_slice(length.as_bytes());
        out.extend_from_slice(&raw[value_end..]);
        return out;
    }

    let method = head
        .start_line
        .split(|&b| b == b' ')
        .next()
        .unwrap_or_default();
    let wants_body = [b"POST".as_slice(), b"PUT", b"PATCH"].contains(&method);
    if body_len == 0 && !wants_body {
        return raw.to_vec();
    }
    let blank = if raw[..end].ends_with(b"\r\n") { 2 } else { 1 };
    let first_lf = raw.iter().position(|&b| b == b'\n').unwrap_or(0);
    let eol: &[u8] = if first_lf > 0 && raw[first_lf - 1] == b'\r' {
        b"\r\n"
    } else {
        b"\n"
    };
    let at = end - blank;
    let mut out = Vec::with_capacity(raw.len() + 32);
    out.extend_from_slice(&raw[..at]);
    out.extend_from_slice(b"Content-Length: ");
    out.extend_from_slice(length.as_bytes());
    out.extend_from_slice(eol);
    out.extend_from_slice(&raw[at..]);
    out
}
