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

/// Parse a message a user edited: split head from body and, if the editor turned every CRLF
/// into LF, put the CRLFs back in the head.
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
}
