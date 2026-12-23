use hermaion_sender::{
    decode_content, parse_head, split_message, update_content_length, DecodeError,
};
use std::io::Write;

#[test]
fn split_and_parse_odd_bytes() {
    let raw: &[u8] = b"GET /\xff HTTP/1.1\nHost:a\r\nX-\xfe:  \x00v\t \r\nbroken\r\n folded: y\r\nDup: 1\r\nDup: 2\n\r\nbody\r\n\r\nmore";
    let (head, body) = split_message(raw);
    assert_eq!(body, b"body\r\n\r\nmore");
    assert_eq!([head, body].concat(), raw);
    let parsed = parse_head(head);
    assert_eq!(parsed.start_line, b"GET /\xff HTTP/1.1");
    let got: Vec<_> = parsed
        .headers
        .iter()
        .map(|h| (h.name, h.value, h.has_colon))
        .collect();
    let want: Vec<(&[u8], &[u8], bool)> = vec![
        (b"Host", b"a", true),
        (b"X-\xfe", b"\x00v", true),
        (b"broken", b"", false),
        (b" folded", b"y", true),
        (b"Dup", b"1", true),
        (b"Dup", b"2", true),
    ];
    assert_eq!(got, want);
    assert_eq!(parsed.headers[0].raw, b"Host:a\r\n");
    assert_eq!(parsed.values("dup").collect::<Vec<_>>(), [b"1", b"2"]);

    assert_eq!(split_message(b"A\n\nB"), (&b"A\n\n"[..], &b"B"[..]));
    assert_eq!(split_message(b"no end\r\n"), (&b"no end\r\n"[..], &b""[..]));
    assert_eq!(split_message(b""), (&b""[..], &b""[..]));
}

#[test]
fn content_length_rules() {
    let cl = |raw: &[u8]| update_content_length(raw);
    assert_eq!(
        cl(b"POST / HTTP/1.1\r\nA: 1\r\n\r\nxy"),
        b"POST / HTTP/1.1\r\nA: 1\r\nContent-Length: 2\r\n\r\nxy"
    );
    assert_eq!(
        cl(b"POST / HTTP/1.1\n\nxy"),
        b"POST / HTTP/1.1\nContent-Length: 2\n\nxy"
    );
    assert_eq!(
        cl(b"POST / HTTP/1.1\r\n\r\n"),
        b"POST / HTTP/1.1\r\nContent-Length: 0\r\n\r\n"
    );
    // Only the first of two is fixed.
    assert_eq!(
        cl(b"POST / HTTP/1.1\r\nContent-Length:9\r\nContent-Length: 7\r\n\r\nabc"),
        b"POST / HTTP/1.1\r\nContent-Length:3\r\nContent-Length: 7\r\n\r\nabc"
    );
    for untouched in [
        &b"GET / HTTP/1.1\r\n\r\n"[..],
        b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
        b"POST / HTTP/1.1\r\nContent-Length: 5\r\n",
    ] {
        assert_eq!(cl(untouched), untouched);
    }
}

/// Changing one line of a folded header would leave the rest of its old value behind. The UI
/// leaves such a request alone too.
#[test]
fn a_folded_content_length_is_left_alone() {
    for request in [
        &b"POST / HTTP/1.1\r\nContent-Length: 1\r\n 2\r\n\r\nabc"[..],
        b"POST / HTTP/1.1\r\nContent-Length:\r\n\t12\r\nHost: x\r\n\r\nabc",
        b"POST / HTTP/1.1\nContent-Length: 1\n \n\nabc",
        // The first one decides, as it does when there are several.
        b"POST / HTTP/1.1\r\nContent-Length: 1\r\n 2\r\nContent-Length: 9\r\n\r\nabc",
    ] {
        assert_eq!(
            update_content_length(request),
            request,
            "{}",
            String::from_utf8_lossy(request)
        );
    }
    // Another header's folded lines change nothing.
    assert_eq!(
        update_content_length(
            b"POST / HTTP/1.1\r\nX: a\r\n b\r\nContent-Length: 1\r\nY: a\r\n b\r\n\r\nabc"
        ),
        b"POST / HTTP/1.1\r\nX: a\r\n b\r\nContent-Length: 3\r\nY: a\r\n b\r\n\r\nabc"
    );
}

/// Review finding 1: smuggling requests carry both headers on purpose.
#[test]
fn finding_1_transfer_encoding_leaves_content_length_alone() {
    for request in [
        &b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 6\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\nGPOST / HTTP/1.1\r\n\r\n"[..],
        b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\nContent-Length: 4\r\n\r\n5c\r\nGPOST / HTTP/1.1\r\n\r\n0\r\n\r\n",
        b"POST / HTTP/1.1\r\nContent-Length: 6\r\ntransfer-ENCODING : xchunked\r\n\r\nabc",
        b"POST / HTTP/1.1\nContent-Length: 6\nTransfer-Encoding:\n\nabc",
    ] {
        assert_eq!(
            update_content_length(request),
            request,
            "{}",
            String::from_utf8_lossy(request)
        );
    }
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

#[test]
fn every_encoding_round_trips() {
    let text = b"hello hello hello hello".repeat(20);
    let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    zlib.write_all(&text).unwrap();
    let mut raw = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    raw.write_all(&text).unwrap();
    let mut br = Vec::new();
    brotli::CompressorWriter::new(&mut br, 4096, 5, 22)
        .write_all(&text)
        .unwrap();
    let zst = zstd::encode_all(&text[..], 3).unwrap();

    for (encoding, body) in [
        ("gzip", gzip(&text)),
        ("X-GZIP", gzip(&text)),
        ("deflate", zlib.finish().unwrap()),
        ("deflate", raw.finish().unwrap()),
        ("br", br),
        ("zstd", zst.clone()),
        ("identity", text.clone()),
        ("", text.clone()),
        ("zstd, gzip", gzip(&zst)),
    ] {
        let out = decode_content(encoding, &body, 1 << 20).unwrap();
        assert_eq!(out.data, text, "{encoding}");
        assert!(!out.truncated, "{encoding}");
    }
}

#[test]
fn bomb_cap_errors_and_cut_input() {
    let bomb = gzip(&vec![0; 20_000_000]);
    let out = decode_content("gzip", &bomb, 1000).unwrap();
    assert_eq!(out.data.len(), 1000);
    assert!(out.truncated);
    let nested = decode_content("gzip, gzip", &gzip(&bomb), 1000).unwrap();
    assert!(nested.data.len() <= 1000 && nested.truncated);

    let out = decode_content("identity", b"abcdef", 3).unwrap();
    assert_eq!((out.data.as_slice(), out.truncated), (&b"abc"[..], true));

    let full = gzip(
        &(0..100_000u32)
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let cut = decode_content("gzip", &full[..full.len() / 2], 1 << 20).unwrap();
    assert!(cut.truncated && !cut.data.is_empty());

    assert!(matches!(
        decode_content("compress", b"x", 10),
        Err(DecodeError::Unsupported(_))
    ));
    assert!(matches!(
        decode_content("gzip", b"not gzip at all", 10),
        Err(DecodeError::Corrupt { .. })
    ));
}
