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

/// Codings undone in one message. Each may expand to the limit, so a long chain is an attack.
const MAX_CODINGS: usize = 5;

/// Why a body was left as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Undecodable {
    /// It decodes to more than the limit.
    TooLarge,
    /// The coding is unknown, or the data is bad.
    Bad,
}

/// Undo `Content-Encoding`: the whole content, or nothing.
pub fn decode_all(encoding: &str, body: &[u8], limit: usize) -> Result<Vec<u8>, Undecodable> {
    undo(encoding, body, limit, false)
}

/// Undo `Content-Encoding`. `None` when the coding is unknown, the data is bad, or a complete
/// body decodes to more than the limit: a part is never passed off as the whole. With
/// `partial` (the input is already cut) whatever could be decoded is returned.
pub fn decode(encoding: &str, body: &[u8], limit: usize, partial: bool) -> Option<Vec<u8>> {
    undo(encoding, body, limit, partial).ok()
}

fn undo(encoding: &str, body: &[u8], limit: usize, partial: bool) -> Result<Vec<u8>, Undecodable> {
    if encoding.split(',').count() > MAX_CODINGS {
        return Err(Undecodable::Bad);
    }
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
                .or_else(|e| match e {
                    Undecodable::TooLarge => Err(e),
                    Undecodable::Bad => {
                        read_all(flate2::read::DeflateDecoder::new(&data[..]), limit, partial)
                    }
                })?,
            "br" => read_all(
                brotli_decompressor::Decompressor::new(&data[..], 8192),
                limit,
                partial,
            )?,
            "zstd" => read_all(
                zstd::stream::read::Decoder::new(&data[..]).map_err(|_| Undecodable::Bad)?,
                limit,
                partial,
            )?,
            _ => return Err(Undecodable::Bad),
        };
    }
    Ok(data)
}

fn read_all(r: impl Read, limit: usize, partial: bool) -> Result<Vec<u8>, Undecodable> {
    let mut out = Vec::new();
    // One byte more than allowed tells "stopped at the limit" from "that was all".
    let end = r.take(limit as u64 + 1).read_to_end(&mut out);
    if out.len() > limit {
        out.truncate(limit);
        return if partial {
            Ok(out)
        } else {
            Err(Undecodable::TooLarge)
        };
    }
    match end {
        Ok(_) => Ok(out),
        Err(_) if partial && !out.is_empty() => Ok(out),
        Err(_) => Err(Undecodable::Bad),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        flate2::read::GzEncoder::new(data, flate2::Compression::fast())
            .read_to_end(&mut out)
            .unwrap();
        out
    }

    #[test]
    fn a_part_is_never_passed_off_as_the_whole() {
        let gz = gzip(&[b'a'; 1000]);
        assert_eq!(decode_all("gzip", &gz, 1000).unwrap().len(), 1000);
        assert_eq!(decode_all("gzip", &gz, 999), Err(Undecodable::TooLarge));
        assert_eq!(decode("gzip", &gz, 999, false), None);
        assert_eq!(decode("gzip", &gz, 999, true).unwrap().len(), 999);
        assert_eq!(decode_all("gzip", b"junk", 999), Err(Undecodable::Bad));
        assert_eq!(decode_all("what", b"junk", 999), Err(Undecodable::Bad));
        // The outer coding fits, the inner one does not.
        let twice = gzip(&gz);
        assert_eq!(
            decode_all("gzip, gzip", &twice, 999),
            Err(Undecodable::TooLarge)
        );
        let mut zlib = Vec::new();
        flate2::read::ZlibEncoder::new(&[b'a'; 1000][..], flate2::Compression::fast())
            .read_to_end(&mut zlib)
            .unwrap();
        assert_eq!(
            decode_all("deflate", &zlib, 999),
            Err(Undecodable::TooLarge)
        );
        assert_eq!(decode_all("deflate", &zlib, 1000).unwrap().len(), 1000);
    }
}
