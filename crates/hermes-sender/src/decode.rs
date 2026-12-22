//! Content decoding with an output cap.

use std::io::{self, Read};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    pub data: Vec<u8>,
    /// The cap was hit, or the compressed input ended early.
    pub truncated: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("unsupported content encoding: {0}")]
    Unsupported(String),
    #[error("corrupt {encoding} data: {source}")]
    Corrupt {
        encoding: &'static str,
        source: io::Error,
    },
}

/// Undoes a `Content-Encoding` value (`gzip`, `deflate`, `br`, `zstd`, `identity`, or a comma
/// separated chain). Output of every stage is limited to `max` bytes, so a decompression bomb
/// cannot exhaust memory.
pub fn decode_content(encoding: &str, body: &[u8], max: usize) -> Result<Decoded, DecodeError> {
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
            "br" => ("br", Box::new(brotli::Decompressor::new(input, 4096))),
            "zstd" => (
                "zstd",
                Box::new(zstd::stream::read::Decoder::new(input).map_err(|source| {
                    DecodeError::Corrupt {
                        encoding: "zstd",
                        source,
                    }
                })?),
            ),
            other => return Err(DecodeError::Unsupported(other.to_string())),
        };
        let mut data = Vec::new();
        match reader.take(max as u64 + 1).read_to_end(&mut data) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof && !data.is_empty() => {
                out.truncated = true;
            }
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
