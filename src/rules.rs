//! Match and replace on request/response head and body.

use std::borrow::Cow;

use memchr::memmem;
use regex::bytes::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleTarget {
    RequestHead,
    RequestBody,
    ResponseHead,
    ResponseBody,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplaceRule {
    #[serde(default)]
    pub id: u64,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub comment: String,
    pub target: RuleTarget,
    #[serde(default)]
    pub is_regex: bool,
    pub find: String,
    #[serde(default)]
    pub replace: String,
    #[serde(default)]
    pub scope_only: bool,
}

fn yes() -> bool {
    true
}

enum Matcher {
    Literal(Box<memmem::Finder<'static>>),
    Regex(Regex),
}

struct Compiled {
    target: RuleTarget,
    scope_only: bool,
    matcher: Matcher,
    replace: Vec<u8>,
}

impl Compiled {
    fn apply(&self, data: &[u8]) -> Option<Vec<u8>> {
        match &self.matcher {
            Matcher::Regex(re) => match re.replace_all(data, &self.replace[..]) {
                Cow::Borrowed(_) => None,
                Cow::Owned(out) => Some(out),
            },
            Matcher::Literal(finder) => {
                let mut hits = finder.find_iter(data).peekable();
                hits.peek()?;
                let len = finder.needle().len();
                let mut out = Vec::with_capacity(data.len());
                let mut last = 0;
                for at in hits {
                    out.extend_from_slice(&data[last..at]);
                    out.extend_from_slice(&self.replace);
                    last = at + len;
                }
                out.extend_from_slice(&data[last..]);
                Some(out)
            }
        }
    }
}

#[derive(Default)]
pub struct CompiledRules {
    pub source: Vec<ReplaceRule>,
    compiled: Vec<Compiled>,
}

impl CompiledRules {
    pub fn new(mut source: Vec<ReplaceRule>) -> Result<Self, String> {
        let mut next = source.iter().map(|r| r.id).max().unwrap_or(0);
        for r in &mut source {
            if r.id == 0 {
                next += 1;
                r.id = next;
            }
        }
        let mut compiled = Vec::new();
        for r in source.iter().filter(|r| r.enabled && !r.find.is_empty()) {
            let matcher = if r.is_regex {
                // In heads `^` and `$` mean line starts and ends.
                let head = matches!(r.target, RuleTarget::RequestHead | RuleTarget::ResponseHead);
                let re = RegexBuilder::new(&r.find)
                    .multi_line(head)
                    .crlf(head)
                    .build()
                    .map_err(|e| format!("rule {}: bad regex: {e}", r.id))?;
                Matcher::Regex(re)
            } else {
                Matcher::Literal(Box::new(
                    memmem::Finder::new(r.find.as_bytes()).into_owned(),
                ))
            };
            compiled.push(Compiled {
                target: r.target,
                scope_only: r.scope_only,
                matcher,
                replace: r.replace.clone().into_bytes(),
            });
        }
        Ok(CompiledRules { source, compiled })
    }

    fn active(&self, target: RuleTarget, in_scope: bool) -> impl Iterator<Item = &Compiled> {
        self.compiled
            .iter()
            .filter(move |c| c.target == target && (in_scope || !c.scope_only))
    }

    pub fn has(&self, target: RuleTarget, in_scope: bool) -> bool {
        self.active(target, in_scope).next().is_some()
    }

    /// `Some` with the new bytes if any rule changed them.
    pub fn apply(&self, target: RuleTarget, in_scope: bool, data: &[u8]) -> Option<Vec<u8>> {
        let mut out: Option<Vec<u8>> = None;
        for c in self.active(target, in_scope) {
            if let Some(new) = c.apply(out.as_deref().unwrap_or(data)) {
                out = Some(new);
            }
        }
        out.filter(|o| o != data)
    }
}
