//! WebSocket relay. Bytes pass through untouched; a copy is parsed to record messages.

use std::sync::Arc;
use std::time::Duration;

use flate2::{Decompress, FlushDecompress, Status};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

use super::head;
use crate::app::App;

pub struct Recorder {
    app: Arc<App>,
    flow_id: u64,
    out: Parser,
    inc: Parser,
}

impl Recorder {
    pub fn new(app: Arc<App>, flow_id: u64, response_head: &[u8]) -> Recorder {
        let deflate = head::values(response_head, "sec-websocket-extensions")
            .any(|v| memchr::memmem::find(v, b"permessage-deflate").is_some());
        let cap = app.settings().max_body();
        Recorder {
            app,
            flow_id,
            out: Parser::new(cap, deflate),
            inc: Parser::new(cap, deflate),
        }
    }
}

/// A message (or the stored start of one).
struct Payload {
    opcode: u8,
    data: Vec<u8>,
    len: u64,
}

/// Incremental frame parser for one direction.
struct Parser {
    cap: usize,
    inflate: Option<Decompress>,
    header: Vec<u8>,
    /// Payload bytes of the current frame still to come.
    left: u64,
    mask: [u8; 4],
    mask_at: usize,
    fin: bool,
    opcode: u8,
    control: Vec<u8>,
    /// The data message being assembled from fragments.
    message: Vec<u8>,
    message_len: u64,
    message_opcode: u8,
    compressed: bool,
}

impl Parser {
    fn new(cap: usize, deflate: bool) -> Parser {
        Parser {
            cap,
            inflate: deflate.then(|| Decompress::new(false)),
            header: Vec::with_capacity(14),
            left: 0,
            mask: [0; 4],
            mask_at: 0,
            fin: false,
            opcode: 0,
            control: Vec::new(),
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

    fn feed(&mut self, mut data: &[u8], emit: &mut impl FnMut(Payload)) {
        while !data.is_empty() {
            if self.left == 0 {
                let need = Self::header_len(&self.header) - self.header.len();
                let n = need.min(data.len());
                self.header.extend_from_slice(&data[..n]);
                data = &data[n..];
                if self.header.len() < Self::header_len(&self.header) {
                    continue;
                }
                self.start_frame();
                if self.left == 0 {
                    self.end_frame(emit);
                }
                continue;
            }
            let n = (data.len() as u64).min(self.left) as usize;
            let control = self.opcode >= 8;
            let target = if control {
                &mut self.control
            } else {
                &mut self.message
            };
            let room = self.cap.saturating_sub(target.len()).min(n);
            let (mask, at) = (self.mask, self.mask_at);
            target.extend(
                data[..room]
                    .iter()
                    .enumerate()
                    .map(|(i, b)| b ^ mask[(at + i) & 3]),
            );
            self.mask_at = (self.mask_at + n) & 3;
            if !control {
                self.message_len += n as u64;
            }
            self.left -= n as u64;
            data = &data[n..];
            if self.left == 0 {
                self.end_frame(emit);
            }
        }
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
        if self.opcode == 1 || self.opcode == 2 {
            self.message.clear();
            self.message_len = 0;
            self.message_opcode = self.opcode;
            self.compressed = h[0] & 0x40 != 0;
        }
    }

    fn end_frame(&mut self, emit: &mut impl FnMut(Payload)) {
        self.header.clear();
        if self.opcode >= 8 {
            let data = std::mem::take(&mut self.control);
            emit(Payload {
                opcode: self.opcode,
                len: data.len() as u64,
                data,
            });
        } else if self.fin {
            let mut data = std::mem::take(&mut self.message);
            let mut len = std::mem::take(&mut self.message_len);
            if self.compressed
                && let Some(z) = &mut self.inflate
                && let Some(plain) = inflate(z, data.clone(), self.cap)
            {
                len = plain.len() as u64;
                data = plain;
            }
            emit(Payload {
                opcode: self.message_opcode,
                data,
                len,
            });
        }
    }
}

/// permessage-deflate (RFC 7692); the window carries over between messages.
fn inflate(z: &mut Decompress, mut input: Vec<u8>, cap: usize) -> Option<Vec<u8>> {
    input.extend_from_slice(&[0, 0, 0xff, 0xff]);
    let mut out = Vec::with_capacity((input.len() * 4).clamp(1024, 1 << 20));
    let mut at = 0;
    loop {
        if out.len() == out.capacity() {
            if out.len() >= cap {
                return Some(out);
            }
            out.reserve(out.len());
        }
        let (before_in, before_out) = (z.total_in(), out.len());
        let status = z
            .decompress_vec(&input[at..], &mut out, FlushDecompress::Sync)
            .ok()?;
        at += (z.total_in() - before_in) as usize;
        if status == Status::StreamEnd {
            z.reset(false);
            return Some(out);
        }
        if at >= input.len() && out.len() < out.capacity() {
            return Some(out);
        }
        if z.total_in() == before_in && out.len() == before_out && out.len() < out.capacity() {
            return Some(out);
        }
    }
}

async fn pump<R, W>(r: &mut R, w: &mut W, mut tap: impl FnMut(&[u8]))
where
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
            tap(buf);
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
    let (mut out_parser, mut in_parser, target) = match recorder {
        Some(r) => (Some(r.out), Some(r.inc), Some((r.app, r.flow_id))),
        None => (None, None, None),
    };
    let record = |parser: &mut Option<Parser>, outgoing: bool, data: &[u8]| {
        let (Some(parser), Some((app, flow_id))) = (parser, &target) else {
            return;
        };
        parser.feed(data, &mut |p| {
            let opcode = match p.opcode {
                2 => "binary",
                8 => "close",
                9 => "ping",
                10 => "pong",
                _ => "text",
            };
            app.store.add_ws(*flow_id, outgoing, opcode, p.data, p.len);
        });
    };
    let out = pump(cr, sw, |d| record(&mut out_parser, true, d));
    let inc = pump(sr, cw, |d| record(&mut in_parser, false, d));
    tokio::pin!(out, inc);
    // Once one side ends, the other gets a moment to say goodbye.
    let grace = Duration::from_secs(5);
    tokio::select! {
        () = &mut out => { let _ = tokio::time::timeout(grace, inc).await; }
        () = &mut inc => { let _ = tokio::time::timeout(grace, out).await; }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_split_anywhere_and_fragmented() {
        // Masked "Hel" + ping + continuation "lo".
        let mut wire = vec![0x01, 0x83, 1, 2, 3, 4];
        wire.extend([b'H' ^ 1, b'e' ^ 2, b'l' ^ 3]);
        wire.extend([0x89, 0x00, 0x80, 0x02, b'l', b'o']);
        for step in [1, 4, wire.len()] {
            let mut p = Parser::new(1024, false);
            let mut got = Vec::new();
            for chunk in wire.chunks(step) {
                p.feed(chunk, &mut |m| got.push((m.opcode, m.data)));
            }
            assert_eq!(got, [(9, vec![]), (1, b"Hello".to_vec())]);
        }
    }

    #[test]
    fn inflates_the_rfc_example() {
        // RFC 7692 7.2.3.2: "Hello" twice with context takeover.
        let mut z = Decompress::new(false);
        let first = inflate(&mut z, vec![0xf2, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00], 1024).unwrap();
        let second = inflate(&mut z, vec![0xf2, 0x00, 0x11, 0x00, 0x00], 1024).unwrap();
        assert_eq!(
            (first.as_slice(), second.as_slice()),
            (&b"Hello"[..], &b"Hello"[..])
        );
    }
}
