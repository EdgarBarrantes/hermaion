//! Content decoding and mime classification.

use std::io::Read;

use crate::proxy::head;

pub fn content_encoding(msg_head: &[u8]) -> Option<String> {
    let v = head::values(msg_head, "content-encoding")
        .map(|v| String::from_utf8_lossy(v).into_owned())
        .collect::<Vec<_>>()
        .join(", ");
    (!v.is_empty()).then_some(v)
}

/// Undo `Content-Encoding`. `None` when the coding is unknown or the data is bad.
/// With `partial` (truncated input) whatever could be decoded is returned.
pub fn decode(encoding: &str, body: &[u8], limit: usize, partial: bool) -> Option<Vec<u8>> {
    let mut data = body.to_vec();
    for coding in encoding.rsplit(',').map(|c| c.trim().to_ascii_lowercase()) {
        if data.is_empty() {
            break;
        }
        data = match coding.as_str() {
            "identity" | "" => data,
            "gzip" | "x-gzip" => {
                read_all(flate2::read::MultiGzDecoder::new(&data[..]), limit, partial)?
            }
            "deflate" => read_all(flate2::read::ZlibDecoder::new(&data[..]), limit, partial)
                .or_else(|| {
                    read_all(flate2::read::DeflateDecoder::new(&data[..]), limit, partial)
                })?,
            "br" => read_all(
                brotli_decompressor::Decompressor::new(&data[..], 8192),
                limit,
                partial,
            )?,
            "zstd" => read_all(
                zstd::stream::read::Decoder::new(&data[..]).ok()?,
                limit,
                partial,
            )?,
            _ => return None,
        };
    }
    Some(data)
}

fn read_all(r: impl Read, limit: usize, partial: bool) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    match r.take(limit as u64).read_to_end(&mut out) {
        Ok(_) => Some(out),
        Err(_) if partial && !out.is_empty() => Some(out),
        Err(_) => None,
    }
}

/// The short mime name used in flows and filters.
pub fn short_mime(content_type: &str) -> &'static str {
    let t = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match t.as_str() {
        "text/html" | "application/xhtml+xml" => "html",
        "text/css" => "css",
        _ if t.ends_with("/json") || t.ends_with("+json") => "json",
        _ if t.ends_with("javascript") || t.ends_with("ecmascript") => "js",
        _ if t.starts_with("image/") => "image",
        _ if t.ends_with("/xml") || t.ends_with("+xml") => "xml",
        _ if t.starts_with("font/") || t.contains("font-") => "font",
        "application/x-www-form-urlencoded" => "text",
        _ if t.starts_with("text/") => "text",
        _ if t.starts_with("audio/") || t.starts_with("video/") => "media",
        _ => "binary",
    }
}

/// Guess from the path, for deciding about requests before any response exists.
pub fn mime_from_path(path: &str) -> Option<&'static str> {
    let path = path.split(['?', '#']).next().unwrap_or("");
    let ext = path
        .rsplit('/')
        .next()?
        .rsplit_once('.')?
        .1
        .to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "ico" | "svg" | "avif" | "bmp" => "image",
        "woff" | "woff2" | "ttf" | "otf" | "eot" => "font",
        "css" => "css",
        "js" | "mjs" => "js",
        _ => return None,
    })
}
