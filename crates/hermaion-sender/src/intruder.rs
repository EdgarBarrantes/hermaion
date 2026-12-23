//! Pure intruder engine: template parsing and lazy request generation.
//!
//! Positions are given as byte offsets ([`Template::from_positions`]) or delimited by `§` pairs
//! (UTF-8 `C2 A7`, [`Template::parse`]; a literal `§` cannot appear in such a template).
//! Payloads are inserted byte for byte (no URL or other encoding).
//!
//! Order of requests:
//! * sniper: position 1 with every payload, then position 2, and so on. Other positions keep
//!   their original marked text.
//! * battering ram: one request per payload.
//! * pitchfork: index `i` of every set; stops at the shortest.
//! * cluster bomb: an odometer in which the **last** set varies fastest.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

const MARKER: &[u8] = "§".as_bytes();

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttackMode {
    Sniper,
    BatteringRam,
    Pitchfork,
    ClusterBomb,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AttackError {
    #[error("unbalanced § marker at byte {offset}")]
    Unbalanced { offset: usize },
    #[error("the template has no positions")]
    NoPositions,
    #[error(
        "position {} ({start}..{end}) is not valid: positions must be in rising order, not \
         overlap, and lie within the template's {len} bytes", index + 1
    )]
    BadPosition {
        /// 0-based.
        index: usize,
        start: usize,
        end: usize,
        len: usize,
    },
    #[error("expected {expected} payload set(s), got {got}")]
    SetCount { expected: usize, got: usize },
    #[error("the number of requests does not fit in 64 bits")]
    TooMany,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    /// One more than the number of positions.
    literals: Vec<Vec<u8>>,
    originals: Vec<Vec<u8>>,
}

impl Template {
    pub fn parse(template: &[u8]) -> Result<Self, AttackError> {
        let mut pieces = Vec::new();
        let (mut last, mut i, mut open) = (0, 0, 0);
        while i + MARKER.len() <= template.len() {
            if &template[i..i + MARKER.len()] == MARKER {
                pieces.push(template[last..i].to_vec());
                open = i;
                i += MARKER.len();
                last = i;
            } else {
                i += 1;
            }
        }
        pieces.push(template[last..].to_vec());
        // An even number of markers gives an odd number of pieces.
        if pieces.len() % 2 == 0 {
            return Err(AttackError::Unbalanced { offset: open });
        }
        let mut literals = Vec::new();
        let mut originals = Vec::new();
        for (n, piece) in pieces.into_iter().enumerate() {
            if n % 2 == 0 {
                literals.push(piece);
            } else {
                originals.push(piece);
            }
        }
        Ok(Template {
            literals,
            originals,
        })
    }

    /// Positions as `(start, end)` byte offsets, `end` exclusive, in rising order and not
    /// overlapping. They may touch and may be empty. The bytes are taken as they are: a `§` in
    /// them is data. No positions at all is an error of [`Requests::new`], as with `parse`.
    pub fn from_positions(
        template: &[u8],
        positions: &[(usize, usize)],
    ) -> Result<Self, AttackError> {
        let mut literals = Vec::with_capacity(positions.len() + 1);
        let mut originals = Vec::with_capacity(positions.len());
        let mut last = 0;
        for (index, &(start, end)) in positions.iter().enumerate() {
            if start < last || end < start || end > template.len() {
                return Err(AttackError::BadPosition {
                    index,
                    start,
                    end,
                    len: template.len(),
                });
            }
            literals.push(template[last..start].to_vec());
            originals.push(template[start..end].to_vec());
            last = end;
        }
        literals.push(template[last..].to_vec());
        Ok(Template {
            literals,
            originals,
        })
    }

    /// Where the positions are in [`baseline`](Self::baseline): what `from_positions` takes.
    pub fn ranges(&self) -> Vec<(usize, usize)> {
        let mut at = 0;
        self.literals
            .iter()
            .zip(&self.originals)
            .map(|(literal, original)| {
                let start = at + literal.len();
                at = start + original.len();
                (start, at)
            })
            .collect()
    }

    pub fn positions(&self) -> usize {
        self.originals.len()
    }

    pub fn original(&self, position: usize) -> Option<&[u8]> {
        self.originals.get(position).map(Vec::as_slice)
    }

    /// The template with the markers removed.
    pub fn baseline(&self) -> Vec<u8> {
        self.render(|i| &self.originals[i])
    }

    fn render<'a>(&'a self, value: impl Fn(usize) -> &'a [u8]) -> Vec<u8> {
        let mut out = self.literals[0].clone();
        for i in 0..self.positions() {
            out.extend_from_slice(value(i));
            out.extend_from_slice(&self.literals[i + 1]);
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedRequest {
    /// 1-based.
    pub n: u64,
    /// One payload for sniper and battering ram, one per position otherwise.
    pub payloads: Vec<String>,
    /// The 0-based position under test (sniper only).
    pub position: Option<usize>,
    pub request: Vec<u8>,
}

/// Lazy iterator over an attack; only the template and the payload sets are held.
#[derive(Debug, Clone)]
pub struct Requests {
    template: Arc<Template>,
    mode: AttackMode,
    sets: Arc<Vec<Vec<String>>>,
    total: u64,
    next: u64,
}

impl Requests {
    pub fn new(
        template: Template,
        mode: AttackMode,
        sets: Vec<Vec<String>>,
    ) -> Result<Self, AttackError> {
        let positions = template.positions();
        if positions == 0 {
            return Err(AttackError::NoPositions);
        }
        let expected = match mode {
            AttackMode::Sniper | AttackMode::BatteringRam => 1,
            AttackMode::Pitchfork | AttackMode::ClusterBomb => positions,
        };
        if sets.len() != expected {
            return Err(AttackError::SetCount {
                expected,
                got: sets.len(),
            });
        }
        let total = match mode {
            AttackMode::Sniper => (sets[0].len() as u64)
                .checked_mul(positions as u64)
                .ok_or(AttackError::TooMany)?,
            AttackMode::BatteringRam => sets[0].len() as u64,
            AttackMode::Pitchfork => sets.iter().map(Vec::len).min().unwrap_or(0) as u64,
            AttackMode::ClusterBomb if sets.iter().any(Vec::is_empty) => 0,
            AttackMode::ClusterBomb => sets
                .iter()
                .try_fold(1u64, |a, s| a.checked_mul(s.len() as u64))
                .ok_or(AttackError::TooMany)?,
        };
        Ok(Requests {
            template: Arc::new(template),
            mode,
            sets: Arc::new(sets),
            total,
            next: 0,
        })
    }

    /// Number of requests in the whole attack.
    pub fn total(&self) -> u64 {
        self.total
    }

    /// The request at 0-based `index`, computed directly.
    pub fn get(&self, index: u64) -> Option<PlannedRequest> {
        if index >= self.total {
            return None;
        }
        let t = &self.template;
        let i = index as usize;
        let (payloads, position, request) = match self.mode {
            AttackMode::Sniper => {
                let len = self.sets[0].len();
                let (position, payload) = (i / len, &self.sets[0][i % len]);
                let request = t.render(|p| {
                    if p == position {
                        payload.as_bytes()
                    } else {
                        &t.originals[p]
                    }
                });
                (vec![payload.clone()], Some(position), request)
            }
            AttackMode::BatteringRam => {
                let payload = &self.sets[0][i];
                let request = t.render(|_| payload.as_bytes());
                (vec![payload.clone()], None, request)
            }
            AttackMode::Pitchfork => {
                let request = t.render(|p| self.sets[p][i].as_bytes());
                let payloads = self.sets.iter().map(|s| s[i].clone()).collect();
                (payloads, None, request)
            }
            AttackMode::ClusterBomb => {
                let mut rest = index;
                let mut picks = vec![0usize; self.sets.len()];
                for (p, set) in self.sets.iter().enumerate().rev() {
                    picks[p] = (rest % set.len() as u64) as usize;
                    rest /= set.len() as u64;
                }
                let request = t.render(|p| self.sets[p][picks[p]].as_bytes());
                let payloads = picks
                    .iter()
                    .zip(self.sets.iter())
                    .map(|(&k, s)| s[k].clone())
                    .collect();
                (payloads, None, request)
            }
        };
        Some(PlannedRequest {
            n: index + 1,
            payloads,
            position,
            request,
        })
    }
}

impl Iterator for Requests {
    type Item = PlannedRequest;

    fn next(&mut self) -> Option<PlannedRequest> {
        let item = self.get(self.next)?;
        self.next += 1;
        Some(item)
    }
}
