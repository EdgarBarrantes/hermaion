//! WebSocket relay. Bytes pass through untouched; a copy is parsed to record messages.
//!
//! What a server can make Hermaion keep is limited per message, per connection, and for
//! compressed messages in all (see the constants). The relay itself has no limit. When the
//! store is behind, the connection being recorded waits for it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use flate2::{Decompress, FlushDecompress, Status};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

use super::head;
use crate::app::App;
use crate::store::WsRow;

/// Bytes kept of one message. The rest is counted.
const MAX_MESSAGE: usize = 1 << 20;
/// Bytes kept of one connection, each message counting `WsRow::OVERHEAD` more than its data.
/// After that the connection is relayed without being recorded.
const MAX_FLOW: u64 = 64 << 20;
/// Bytes inflated for one connection, kept or not. Recording stops here too.
const MAX_INFLATED: u64 = 1 << 30;
/// A compressed message may be kept at this many times its size on the wire...
const FAIR_RATIO: u64 = 32;
/// ...and beyond that only while all connections together have kept less than this extra.
const MAX_EXCESS: u64 = 1 << 30;
/// Messages are handed to the store in batches of about this size.
const BATCH: usize = 1 << 20;

pub struct Recorder {
    app: Arc<App>,
    flow_id: u64,
    deflate: bool,
}

impl Recorder {
    pub fn new(app: Arc<App>, flow_id: u64, response_head: &[u8]) -> Recorder {
        let deflate = head::values(response_head, "sec-websocket-extensions")
            .any(|v| memchr::memmem::find(v, b"permessage-deflate").is_some());
        Recorder {
            app,
            flow_id,
            deflate,
        }
    }
}

/// A message (or the stored start of one).
struct Payload {
    opcode: u8,
    data: Vec<u8>,
    /// Bytes on the wire when it was inflated, otherwise 0.
    compressed: u64,
    len: u64,
}

/// Incremental frame parser for one direction.
struct Parser {
    inflate: Option<Inflater>,
    header: Vec<u8>,
    /// Payload bytes of the current frame still to come.
    left: u64,
    mask: [u8; 4],
    mask_at: usize,
    fin: bool,
    opcode: u8,
    control: Vec<u8>,
    control_len: u64,
    /// The data message being assembled from fragments, as on the wire.
    message: Vec<u8>,
    message_len: u64,
    message_opcode: u8,
    compressed: bool,
}

/// Append as much as the cap on one message allows.
fn keep(target: &mut Vec<u8>, data: &[u8]) {
    let room = MAX_MESSAGE.saturating_sub(target.len());
    target.extend_from_slice(&data[..data.len().min(room)]);
}

impl Parser {
    fn new(deflate: bool) -> Parser {
        Parser {
            inflate: deflate.then(Inflater::new),
            header: Vec::with_capacity(14),
            left: 0,
            mask: [0; 4],
            mask_at: 0,
            fin: false,
            opcode: 0,
            control: Vec::new(),
            control_len: 0,
            message: Vec::new(),
            message_len: 0,
            message_opcode: 1,
            compressed: false,
        }
    }

    fn header_len(h: &[u8]) -> usize {
        if h.len() < 2 {
            return 2;
        }
        let extended = match h[1] & 0x7f {
            126 => 2,
            127 => 8,
            _ => 0,
        };
        2 + extended + if h[1] & 0x80 != 0 { 4 } else { 0 }
    }

    /// Parse until the data is used up or `out` holds a batch. Returns how much was parsed.
    fn feed(&mut self, data: &[u8], out: &mut Vec<Payload>) -> usize {
        let mut at = 0;
        let mut batch = 0;
        let mut counted = out.len();
        while at < data.len() && batch < BATCH {
            let rest = &data[at..];
            if self.left == 0 {
                let need = Self::header_len(&self.header) - self.header.len();
                let n = need.min(rest.len());
                self.header.extend_from_slice(&rest[..n]);
                at += n;
                if self.header.len() < Self::header_len(&self.header) {
                    continue;
                }
                self.start_frame();
            } else {
                let mut plain = [0; 4096];
                let n = self.left.min(rest.len().min(plain.len()) as u64) as usize;
                let plain = &mut plain[..n];
                for (i, (p, b)) in plain.iter_mut().zip(rest).enumerate() {
                    *p = b ^ self.mask[(self.mask_at + i) & 3];
                }
                self.payload(plain);
                self.mask_at = (self.mask_at + n) & 3;
                self.left -= n as u64;
                at += n;
            }
            if self.left == 0 {
                self.end_frame(out);
                if let Some(p) = out.get(counted) {
                    batch += p.data.capacity() + WsRow::OVERHEAD;
                    counted += 1;
                }
            }
        }
        at
    }

    fn start_frame(&mut self) {
        let h = &self.header;
        self.fin = h[0] & 0x80 != 0;
        self.opcode = h[0] & 0x0f;
        let (len, at) = match h[1] & 0x7f {
            126 => (u16::from_be_bytes([h[2], h[3]]) as u64, 4),
            127 => (u64::from_be_bytes(h[2..10].try_into().unwrap()), 10),
            n => (n as u64, 2),
        };
        self.mask = if h[1] & 0x80 != 0 {
            h[at..at + 4].try_into().unwrap()
        } else {
            [0; 4]
        };
        self.mask_at = 0;
        self.left = len;
        // 3 to 7 are reserved for further kinds of data.
        if (1..8).contains(&self.opcode) {
            self.message.clear();
            self.message_len = 0;
            self.message_opcode = self.opcode;
            self.compressed = h[0] & 0x40 != 0 && self.inflate.is_some();
            if let Some(z) = &mut self.inflate {
                z.start();
            }
        }
    }

    fn payload(&mut self, data: &[u8]) {
        if self.opcode >= 8 {
            self.control_len += data.len() as u64;
            keep(&mut self.control, data);
            return;
        }
        self.message_len += data.len() as u64;
        keep(&mut self.message, data);
        if self.compressed
            && let Some(z) = &mut self.inflate
        {
            z.push(data);
        }
    }

    fn end_frame(&mut self, out: &mut Vec<Payload>) {
        self.header.clear();
        if self.opcode >= 8 {
            out.push(Payload {
                opcode: self.opcode,
                data: std::mem::take(&mut self.control),
                compressed: 0,
                len: std::mem::take(&mut self.control_len),
            });
        } else if self.fin {
            let wire = std::mem::take(&mut self.message);
            let wire_len = std::mem::take(&mut self.message_len);
            let plain = match &mut self.inflate {
                Some(z) if std::mem::take(&mut self.compressed) => z.finish(),
                _ => None,
            };
            let inflated = plain.is_some();
            // What does not inflate is shown as it was sent.
            let (data, len) = plain.unwrap_or((wire, wire_len));
            out.push(Payload {
                opcode: self.message_opcode,
                data,
                compressed: if inflated { wire_len } else { 0 },
                len,
            });
        }
    }
}

/// permessage-deflate (RFC 7692). The window carries over between messages, so a message is
/// always inflated to its end, but only its start is kept.
struct Inflater {
    z: Decompress,
    out: Vec<u8>,
    len: u64,
    failed: bool,
    /// Everything inflated so far.
    total: u64,
}

impl Inflater {
    fn new() -> Inflater {
        Inflater {
            z: Decompress::new(false),
            out: Vec::new(),
            len: 0,
            failed: false,
            total: 0,
        }
    }

    fn start(&mut self) {
        self.out.clear();
        self.len = 0;
    }

    fn push(&mut self, mut input: &[u8]) {
        let mut buf = [0; 16 * 1024];
        while !self.failed {
            let before = (self.z.total_in(), self.z.total_out());
            let Ok(status) = self.z.decompress(input, &mut buf, FlushDecompress::Sync) else {
                self.failed = true;
                return;
            };
            let used = (self.z.total_in() - before.0) as usize;
            let made = (self.z.total_out() - before.1) as usize;
            input = &input[used..];
            self.len += made as u64;
            self.total += made as u64;
            keep(&mut self.out, &buf[..made]);
            if status == Status::StreamEnd {
                // A final block; what follows starts a new stream.
                self.z.reset(false);
                if input.is_empty() {
                    return;
                }
            } else if input.is_empty() && made < buf.len() || used == 0 && made == 0 {
                return;
            }
        }
    }

    /// The kept start of the message and its whole length. `None` when it was not deflate data,
    /// after which the window is lost and nothing later can be inflated either.
    fn finish(&mut self) -> Option<(Vec<u8>, u64)> {
        self.push(&[0, 0, 0xff, 0xff]);
        let out = std::mem::take(&mut self.out);
        (!self.failed).then_some((out, self.len))
    }
}

/// Records one connection, both directions.
struct Tap {
    app: Arc<App>,
    flow_id: u64,
    kept: AtomicU64,
    stopped: AtomicBool,
    /// Bytes relayed after recording stopped.
    unseen: AtomicU64,
}

fn row(outgoing: bool, opcode: &'static str, data: Vec<u8>, len: u64) -> WsRow {
    WsRow {
        ts: crate::model::now_ms(),
        outgoing,
        opcode,
        data,
        len,
    }
}

fn notice(outgoing: bool, text: String) -> WsRow {
    let len = text.len() as u64;
    row(outgoing, "notice", text.into_bytes(), len)
}

impl Tap {
    /// Record a piece of one direction. Waits while the store is behind.
    async fn record(&self, slot: &mut Option<Parser>, outgoing: bool, mut data: &[u8]) {
        while !data.is_empty() {
            if self.stopped.load(Relaxed) {
                *slot = None;
                self.unseen.fetch_add(data.len() as u64, Relaxed);
                return;
            }
            let Some(parser) = slot else { return };
            let mut messages = Vec::new();
            let n = parser.feed(data, &mut messages);
            data = &data[n..];
            let inflated = parser.inflate.as_ref().map_or(0, |z| z.total);
            let mut rows = Vec::with_capacity(messages.len());
            for m in messages {
                let m = self.fair(m);
                let cost = (m.data.len() + WsRow::OVERHEAD) as u64;
                if self.kept.fetch_add(cost, Relaxed) + cost > MAX_FLOW {
                    self.stop(&mut rows, outgoing, "64 MiB of messages were recorded");
                    break;
                }
                let opcode = match m.opcode {
                    1 => "text",
                    2 => "binary",
                    8 => "close",
                    9 => "ping",
                    10 => "pong",
                    _ => "other",
                };
                rows.push(row(outgoing, opcode, m.data, m.len));
            }
            if inflated > MAX_INFLATED {
                self.stop(&mut rows, outgoing, "its messages inflated to over 1 GiB");
            }
            if !rows.is_empty() {
                self.app.store.record_ws(self.flow_id, rows).await;
            }
        }
    }

    fn stop(&self, rows: &mut Vec<WsRow>, outgoing: bool, why: &str) {
        if !self.stopped.swap(true, Relaxed) {
            rows.push(notice(
                outgoing,
                format!("Hermaion stopped recording this WebSocket: {why}. It is still relayed."),
            ));
        }
    }

    /// Cut a message that inflated out of all proportion once the shared allowance is used up.
    fn fair(&self, mut m: Payload) -> Payload {
        let fair = m.compressed.saturating_mul(FAIR_RATIO);
        let excess = (m.data.len() as u64).saturating_sub(fair);
        if m.compressed > 0 && excess > 0 {
            let used = &self.app.store.ws_excess;
            if used.load(Relaxed) + excess > MAX_EXCESS {
                m.data.truncate(fair as usize);
                m.data.shrink_to_fit();
            } else {
                used.fetch_add(excess, Relaxed);
            }
        }
        m
    }

    async fn finish(&self) {
        let unseen = self.unseen.load(Relaxed);
        if unseen > 0 {
            let text = format!("{unseen} more bytes were relayed and not recorded.");
            let rows = vec![notice(false, text)];
            self.app.store.record_ws(self.flow_id, rows).await;
        }
    }
}

async fn pump<R, W>(
    r: &mut R,
    w: &mut W,
    tap: Option<&Tap>,
    mut parser: Option<Parser>,
    outgoing: bool,
) where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    loop {
        let n = {
            let Ok(buf) = r.fill_buf().await else { break };
            if buf.is_empty() {
                break;
            }
            // Recorded before it is passed on, so the reply can never be stored first.
            if let Some(tap) = tap {
                tap.record(&mut parser, outgoing, buf).await;
            }
            if w.write_all(buf).await.is_err() || w.flush().await.is_err() {
                break;
            }
            buf.len()
        };
        r.consume(n);
    }
    let _ = w.shutdown().await;
}

/// Copy both directions until they end. Without a recorder this is a plain tunnel.
pub async fn relay<CR, CW, SR, SW>(
    cr: &mut CR,
    cw: &mut CW,
    sr: &mut SR,
    sw: &mut SW,
    recorder: Option<Recorder>,
) where
    CR: AsyncBufRead + Unpin,
    CW: AsyncWrite + Unpin,
    SR: AsyncBufRead + Unpin,
    SW: AsyncWrite + Unpin,
{
    let parser = || recorder.as_ref().map(|r| Parser::new(r.deflate));
    let (out_parser, in_parser) = (parser(), parser());
    let tap = recorder.map(|r| Tap {
        app: r.app,
        flow_id: r.flow_id,
        kept: AtomicU64::new(0),
        stopped: AtomicBool::new(false),
        unseen: AtomicU64::new(0),
    });
    {
        let out = pump(cr, sw, tap.as_ref(), out_parser, true);
        let inc = pump(sr, cw, tap.as_ref(), in_parser, false);
        tokio::pin!(out, inc);
        // Once one side ends, the other gets a moment to say goodbye.
        let grace = Duration::from_secs(5);
        tokio::select! {
            () = &mut out => { let _ = tokio::time::timeout(grace, inc).await; }
            () = &mut inc => { let _ = tokio::time::timeout(grace, out).await; }
        }
    }
    if let Some(tap) = tap {
        tap.finish().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(p: &mut Parser, wire: &[u8], step: usize) -> Vec<Payload> {
        let mut got = Vec::new();
        for mut chunk in wire.chunks(step) {
            while !chunk.is_empty() {
                let n = p.feed(chunk, &mut got);
                chunk = &chunk[n..];
            }
        }
        got
    }

    #[test]
    fn frames_split_anywhere_and_fragmented() {
        // Masked "Hel" + ping + continuation "lo".
        let mut wire = vec![0x01, 0x83, 1, 2, 3, 4];
        wire.extend([b'H' ^ 1, b'e' ^ 2, b'l' ^ 3]);
        wire.extend([0x89, 0x00, 0x80, 0x02, b'l', b'o']);
        for step in [1, 4, wire.len()] {
            let got = all(&mut Parser::new(false), &wire, step);
            let got: Vec<_> = got.into_iter().map(|m| (m.opcode, m.data)).collect();
            assert_eq!(got, [(9, vec![]), (1, b"Hello".to_vec())]);
        }
    }

    #[test]
    fn inflates_the_rfc_example() {
        // RFC 7692 7.2.3.2: "Hello" twice with context takeover, then 7.2.3.3 (not compressed)
        // and 7.2.3.4 (a final block).
        let first = [0xf2, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00];
        let second = [0xf2, 0x00, 0x11, 0x00, 0x00];
        let stored = [0, 5, 0, 0xfa, 0xff, 0x48, 0x65, 0x6c, 0x6c, 0x6f, 0];
        let last = [0xf3, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00, 0x00];
        let mut wire = Vec::new();
        for m in [&first[..], &second, &stored, &last, &first] {
            wire.extend([0xc1, m.len() as u8]);
            wire.extend(m);
        }
        for step in [1, 3, wire.len()] {
            for m in all(&mut Parser::new(true), &wire, step) {
                assert_eq!((m.data.as_slice(), m.len), (&b"Hello"[..], 5));
            }
        }
    }

    #[test]
    fn a_long_message_is_cut_but_keeps_the_window_for_the_next() {
        use flate2::{Compress, Compression, FlushCompress};
        // Text that never repeats itself, so the next message can only refer to its end.
        let mut x = 1u32;
        let long: Vec<u8> = std::iter::repeat_with(|| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 24) as u8
        })
        .take(3 << 20)
        .collect();
        let next = long[long.len() - 20_000..].to_vec();
        let mut z = Compress::new(Compression::default(), false);
        let mut wire = Vec::new();
        for plain in [&long, &next] {
            let mut out = Vec::with_capacity(4 << 20);
            z.compress_vec(plain, &mut out, FlushCompress::Sync)
                .unwrap();
            out.truncate(out.len() - 4);
            wire.extend([0xc2, 127]);
            wire.extend((out.len() as u64).to_be_bytes());
            wire.extend(out);
        }
        assert!(wire.len() < long.len() + 10_000, "the window was not used");
        let got = all(&mut Parser::new(true), &wire, 32 * 1024);
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].data.len(), got[0].len), (MAX_MESSAGE, 3 << 20));
        assert!(got[0].data == long[..MAX_MESSAGE]);
        assert!(got[1].data == next);
    }

    #[test]
    fn what_does_not_inflate_is_kept_as_sent() {
        let wire = [0xc1, 3, 0xff, 0xff, 0xff, 0x81, 1, b'a'];
        let got = all(&mut Parser::new(true), &wire, 1);
        assert_eq!((&got[0].data[..], got[0].len), (&[0xff; 3][..], 3));
        assert_eq!(got[1].data, b"a");
    }

    #[test]
    fn a_batch_ends_before_it_grows_large() {
        let mut p = Parser::new(false);
        let wire = [0x8a, 0].repeat(100_000);
        let mut got = Vec::new();
        assert!(p.feed(&wire, &mut got) < wire.len());
        assert!(got.len() <= BATCH / WsRow::OVERHEAD);
    }
}
