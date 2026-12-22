//! Content decoding with an output cap.

use std::io::{self, BufReader, Read};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    pub data: Vec<u8>,
    /// The cap was hit, or the compressed input ended early or turned out to be damaged.
    /// `data` is then what was decoded up to that point.
    pub truncated: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("unsupported content encoding: {0}")]
    Unsupported(String),
    #[error("too many content codings: {count} (at most {MAX_CODINGS} are decoded)")]
    TooManyCodings { count: usize },
    #[error("corrupt {encoding} data: {source}")]
    Corrupt {
        encoding: &'static str,
        source: io::Error,
    },
}

/// More than any real response has; each stage costs up to `max` bytes of decoding work.
const MAX_CODINGS: usize = 5;

/// Input handed to the brotli and zstd decoders at a time. They drop the output of the step in
/// which they find an error, so small steps are what keeps the data before the damage.
const BROTLI_STEP: usize = 8;
const ZSTD_STEP: usize = 64;

/// Undoes a `Content-Encoding` value (`gzip`, `deflate`, `br`, `zstd`, `identity`, or a comma
/// separated chain). Output of every stage is limited to `max` bytes, so a decompression bomb
/// cannot exhaust memory. A chain of more than five codings (not counting `identity`) is refused.
///
/// Damaged input, whether cut short, corrupted or followed by junk, still gives everything
/// decoded before the damage, with [`Decoded::truncated`] set. Only input that yields nothing at
/// all is [`DecodeError::Corrupt`]. (`deflate` and `br` mark their own end, so junk after it is
/// not even looked at and does not set `truncated`.)
///
/// This is plain CPU work on the calling thread: in async code, run it in `spawn_blocking`.
pub fn decode_content(encoding: &str, body: &[u8], max: usize) -> Result<Decoded, DecodeError> {
    let count = encoding
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case("identity"))
        .count();
    if count > MAX_CODINGS {
        return Err(DecodeError::TooManyCodings { count });
    }
    let mut out = Decoded {
        data: Vec::new(),
        truncated: false,
    };
    let mut current: Option<Vec<u8>> = None;
    for token in encoding.rsplit(',') {
        let token = token.trim().to_ascii_lowercase();
        let input = current.as_deref().unwrap_or(body);
        if token.is_empty() || token == "identity" || input.is_empty() {
            continue;
        }
        let (name, reader): (&'static str, Box<dyn Read + '_>) = match token.as_str() {
            "gzip" | "x-gzip" => ("gzip", Box::new(flate2::read::MultiGzDecoder::new(input))),
            // "deflate" should be zlib-wrapped, but some servers send a raw stream.
            "deflate" if is_zlib(input) => {
                ("deflate", Box::new(flate2::read::ZlibDecoder::new(input)))
            }
            "deflate" => (
                "deflate",
                Box::new(flate2::read::DeflateDecoder::new(input)),
            ),
            "br" => (
                "br",
                Box::new(brotli::Decompressor::new(input, BROTLI_STEP)),
            ),
            "zstd" => (
                "zstd",
                Box::new(
                    zstd::stream::read::Decoder::with_buffer(BufReader::with_capacity(
                        ZSTD_STEP, input,
                    ))
                    .map_err(|source| DecodeError::Corrupt {
                        encoding: "zstd",
                        source,
                    })?,
                ),
            ),
            other => return Err(DecodeError::Unsupported(other.to_string())),
        };
        let mut data = Vec::new();
        // On an error, `read_to_end` leaves what was read before it in `data`.
        match reader
            .take((max as u64).saturating_add(1))
            .read_to_end(&mut data)
        {
            Ok(_) => {}
            Err(_) if !data.is_empty() => out.truncated = true,
            Err(source) => {
                return Err(DecodeError::Corrupt {
                    encoding: name,
                    source,
                })
            }
        }
        if data.len() > max {
            data.truncate(max);
            out.truncated = true;
        }
        current = Some(data);
    }
    out.data = current.unwrap_or_else(|| {
        out.truncated = body.len() > max;
        body[..body.len().min(max)].to_vec()
    });
    Ok(out)
}

fn is_zlib(data: &[u8]) -> bool {
    data.len() >= 2
        && data[0] & 0x0f == 8
        && u16::from_be_bytes([data[0], data[1]]).is_multiple_of(31)
}
