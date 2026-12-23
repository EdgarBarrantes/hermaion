//! Damaged and hostile compressed bodies.
use hermaion_sender::{decode_content, DecodeError};
use std::io::Write;
use std::time::{Duration, Instant};

fn html() -> Vec<u8> {
    (0..60_000u64)
        .flat_map(|i| format!("<li>item {i} {}</li>\n", i * 7919 % 10007).into_bytes())
        .collect()
}

fn gzip(data: &[u8], level: u32) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(level));
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

/// The text in every encoding; deflate both zlib-wrapped and raw.
fn encoded(text: &[u8]) -> Vec<(&'static str, Vec<u8>)> {
    let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    zlib.write_all(text).unwrap();
    let mut raw = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    raw.write_all(text).unwrap();
    let mut br = Vec::new();
    brotli::CompressorWriter::new(&mut br, 4096, 5, 22)
        .write_all(text)
        .unwrap();
    vec![
        ("gzip", gzip(text, 6)),
        ("deflate", zlib.finish().unwrap()),
        ("deflate", raw.finish().unwrap()),
        ("br", br),
        ("zstd", zstd::encode_all(text, 3).unwrap()),
    ]
}

/// Review finding 4.
#[test]
fn finding_4_cut_input_keeps_the_partial_data_in_every_encoding() {
    let text = html();
    for (name, body) in encoded(&text) {
        for (cut, at_least) in [
            (body.len() / 10, text.len() / 40),
            (body.len() / 2, text.len() / 4),
            (body.len() - 1, text.len() * 9 / 10),
        ] {
            let out = decode_content(name, &body[..cut], 10 << 20)
                .unwrap_or_else(|e| panic!("{name} cut to {cut} of {}: {e}", body.len()));
            assert!(out.truncated, "{name} cut to {cut}");
            assert!(text.starts_with(&out.data), "{name} cut to {cut}");
            assert!(
                out.data.len() >= at_least,
                "{name} cut to {cut} of {}: only {} bytes",
                body.len(),
                out.data.len()
            );
        }
    }
}

/// Review finding 9.
#[test]
fn finding_9_trailing_junk_keeps_the_whole_body_in_every_encoding() {
    for text in [html(), b"short body".to_vec()] {
        for (name, mut body) in encoded(&text) {
            body.extend_from_slice(b"\0\0trailing");
            let out = decode_content(name, &body, 10 << 20)
                .unwrap_or_else(|e| panic!("{name} ({} bytes): {e}", text.len()));
            assert!(out.data == text, "{name}: {} bytes", out.data.len());
        }
    }
}

/// Review finding 9: damage keeps what came before it, wherever it is: no less than cutting the
/// input at that point would give.
#[test]
fn finding_9_late_corruption_keeps_what_was_decoded_before_it() {
    // Small enough to fit a decoder's internal buffer, and large.
    for text in [html()[..20_000].to_vec(), html()[..600_000].to_vec()] {
        for (name, body) in encoded(&text) {
            for step in 1..8 {
                let at = body.len() * step / 8;
                for fill in [0xff, 0, 0xaa] {
                    let cut =
                        decode_content(name, &body[..at], 10 << 20).map_or(0, |d| d.data.len());
                    // A small zstd body is a single block, which decodes whole or not at all.
                    if cut == 0 && name == "zstd" {
                        continue;
                    }
                    let mut damaged = body.clone();
                    damaged[at..].fill(fill);
                    let what = format!("{name}, {} of {} good, fill {fill}", at, body.len());
                    let out = decode_content(name, &damaged, 10 << 20)
                        .unwrap_or_else(|e| panic!("{what}: {e}"));
                    let good = out
                        .data
                        .iter()
                        .zip(&text)
                        .take_while(|(a, b)| a == b)
                        .count();
                    // Brotli has no checksum: damage can happen to be a valid stream.
                    assert!(out.truncated || name == "br", "{what}");
                    assert!(good + 200 >= cut, "{what}: {good} kept, {cut} possible");
                }
            }
        }
    }
}

/// Review finding 10.
#[test]
fn finding_10_more_than_five_codings_are_refused_quickly() {
    let mut body = b"hello".to_vec();
    for _ in 0..5 {
        body = gzip(&body, 6);
    }
    let five = "gzip, identity, gzip,, gzip, gzip, gzip";
    assert_eq!(decode_content(five, &body, 1000).unwrap().data, b"hello");

    let began = Instant::now();
    let six = decode_content("gzip,gzip,gzip,gzip,gzip,gzip", &gzip(&body, 6), 1000);
    assert!(matches!(six, Err(DecodeError::TooManyCodings { count: 6 })));
    let many = vec!["gzip"; 200_000].join(",");
    let many = decode_content(&many, &vec![0; 10 << 20], 10 << 20);
    assert!(matches!(many, Err(DecodeError::TooManyCodings { .. })));
    assert!(began.elapsed() < Duration::from_secs(3));
}

/// Review finding 11: `usize::MAX` means no limit.
#[test]
fn finding_11_decode_without_a_limit() {
    for (name, body) in encoded(b"hello") {
        let out = decode_content(name, &body, usize::MAX).unwrap();
        assert_eq!(
            (&out.data[..], out.truncated),
            (&b"hello"[..], false),
            "{name}"
        );
    }
    assert_eq!(decode_content("", b"hi", usize::MAX).unwrap().data, b"hi");
}
