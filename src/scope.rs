//! Scope rules. An empty include list means nothing is in scope.
//!
//! The normalisation is written down in docs/ARCHITECTURE.md under `ScopeRule`. In short:
//! includes are read the one standard way, excludes are read every way a server might, and
//! whatever cannot be read is out of scope.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ScopeRule {
    pub enabled: bool,
    pub scheme: String,
    pub host: String,
    pub port: Option<u16>,
    pub path_prefix: String,
}

impl Default for ScopeRule {
    fn default() -> Self {
        ScopeRule {
            enabled: true,
            scheme: "any".into(),
            host: String::new(),
            port: None,
            path_prefix: String::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Scope {
    pub include: Vec<ScopeRule>,
    pub exclude: Vec<ScopeRule>,
}

impl Scope {
    /// Whether every enabled rule means something. [`CompiledScope::new`] takes rules that
    /// fail this too (an old project may hold some) and reads them the safe way.
    pub fn check(&self) -> Result<(), String> {
        for rule in self.include.iter().filter(|r| r.enabled) {
            Base::new(rule)?;
            include_prefix(&rule.path_prefix)?;
        }
        for rule in self.exclude.iter().filter(|r| r.enabled) {
            Base::new(rule)?;
            exclude_prefixes(&rule.path_prefix)?;
        }
        Ok(())
    }
}

/// Everything in a rule but the path.
struct Base {
    scheme: Option<String>,
    /// `None` is every host.
    host: Option<Regex>,
    port: Option<u16>,
}

impl Base {
    fn new(rule: &ScopeRule) -> Result<Base, String> {
        let scheme = rule.scheme.trim().to_ascii_lowercase();
        let scheme = match scheme.as_str() {
            "any" | "" => None,
            "http" | "https" => Some(scheme),
            _ => return Err(format!("scheme {scheme:?} is not any, http or https")),
        };
        let host = rule.host.trim();
        if host.is_empty() {
            return Ok(Base {
                scheme,
                host: None,
                port: rule.port,
            });
        }
        let (host, port) = if regex_source(host).is_some() {
            (host, None)
        } else {
            split_port(host)?
        };
        if let (Some(a), Some(b)) = (port, rule.port)
            && a != b
        {
            return Err(format!("host {host:?} names port {a}, the port field {b}"));
        }
        Ok(Base {
            scheme,
            host: Some(host_regex(host)?),
            port: rule.port.or(port),
        })
    }

    fn matches(&self, scheme: &str, host: &str, port: u16) -> bool {
        self.scheme.as_deref().is_none_or(|s| s == scheme)
            && self.port.is_none_or(|p| p == port)
            && self.host.as_ref().is_none_or(|h| h.is_match(host))
    }
}

struct Include {
    base: Base,
    prefix: Vec<Vec<u8>>,
}

struct Exclude {
    base: Base,
    /// Every reading of the prefix; empty when the rule covers all paths.
    prefixes: Vec<Vec<String>>,
}

impl Exclude {
    /// What an exclude that cannot be understood becomes.
    fn everything() -> Exclude {
        Exclude {
            base: Base {
                scheme: None,
                host: None,
                port: None,
            },
            prefixes: Vec::new(),
        }
    }
}

/// Scope with its patterns compiled, for the proxy path.
#[derive(Default)]
pub struct CompiledScope {
    pub source: Scope,
    include: Vec<Include>,
    exclude: Vec<Exclude>,
}

impl CompiledScope {
    /// Fails for a bad `/regex/` only. Another rule that means nothing (see [`Scope::check`])
    /// matches nothing as an include and everything as an exclude.
    pub fn new(source: Scope) -> Result<Self, String> {
        for rule in source.include.iter().chain(&source.exclude) {
            if rule.enabled && regex_source(rule.host.trim()).is_some() {
                host_regex(rule.host.trim())?;
            }
        }
        let include = source
            .include
            .iter()
            // An include without a host is an unfinished rule, not "everything".
            .filter(|r| r.enabled && !r.host.trim().is_empty())
            .filter_map(|r| {
                Some(Include {
                    base: Base::new(r).ok()?,
                    prefix: include_prefix(&r.path_prefix).ok()?,
                })
            })
            .collect();
        let exclude = source
            .exclude
            .iter()
            .filter(|r| r.enabled)
            .map(|r| match (Base::new(r), exclude_prefixes(&r.path_prefix)) {
                (Ok(base), Ok(prefixes)) => Exclude { base, prefixes },
                _ => Exclude::everything(),
            })
            .collect();
        Ok(CompiledScope {
            source,
            include,
            exclude,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.include.is_empty()
    }

    /// `port` 0 stands for the default port of the scheme. `path` may carry a query.
    pub fn matches(&self, scheme: &str, host: &str, port: u16, path: &str) -> bool {
        if self.include.is_empty() {
            return false;
        }
        let Some(host) = canonical_host(host) else {
            return false;
        };
        let scheme = scheme.to_ascii_lowercase();
        let port = match (port, scheme.as_str()) {
            (0, "https") => 443,
            (0, _) => 80,
            (p, _) => p,
        };
        let segments = plain_segments(path);
        let included = self.include.iter().any(|r| {
            r.base.matches(&scheme, &host, port)
                && (r.prefix.is_empty()
                    || segments.as_ref().is_some_and(|s| s.starts_with(&r.prefix)))
        });
        if !included {
            return false;
        }
        // Read once, and only when some exclude depends on the path.
        let mut readings = None;
        !self.exclude.iter().any(|r| {
            r.base.matches(&scheme, &host, port)
                && (r.prefixes.is_empty()
                    || match readings.get_or_insert_with(|| path_readings(path)) {
                        // Too long or too deeply encoded to tell.
                        None => true,
                        Some(texts) => texts.iter().any(|t| visits(t, &r.prefixes)),
                    })
        })
    }
}

impl CompiledScope {
    /// [`matches`](Self::matches), and in scope for every reading of the path that some server
    /// might take. `matches` reads an include the one standard way, so it lets `/app/..%2fadmin`
    /// pass for `/app`; whoever sends on a model's behalf (see `gate.rs`) must not.
    pub fn matches_however_read(&self, scheme: &str, host: &str, port: u16, path: &str) -> bool {
        // Settles the excludes: they are always read every way.
        if !self.matches(scheme, host, port, path) {
            return false;
        }
        let Some(host) = canonical_host(host) else {
            return false;
        };
        let scheme = scheme.to_ascii_lowercase();
        let port = match (port, scheme.as_str()) {
            (0, "https") => 443,
            (0, _) => 80,
            (p, _) => p,
        };
        let includes: Vec<&Include> = self
            .include
            .iter()
            .filter(|r| r.base.matches(&scheme, &host, port))
            .collect();
        if includes.iter().any(|r| r.prefix.is_empty()) {
            return true;
        }
        let inside = |text: &[u8], params, empty| {
            let names = segments(text, params, empty);
            includes.iter().any(|r| names.starts_with(&r.prefix))
        };
        path_readings(path).is_some_and(|texts| {
            texts.iter().all(|t| {
                [false, true]
                    .into_iter()
                    .all(|params| inside(t, params, false) && inside(t, params, true))
            })
        })
    }
}

// ---- hosts ----

/// The pattern inside `/regex/`.
fn regex_source(host: &str) -> Option<&str> {
    host.strip_prefix('/')?.strip_suffix('/')
}

/// `host:port` typed into the host field.
fn split_port(host: &str) -> Result<(&str, Option<u16>), String> {
    let (name, port) = match host.strip_prefix('[').and_then(|h| h.split_once(']')) {
        Some((_, "")) => return Ok((host, None)),
        Some((name, rest)) => (name, rest.strip_prefix(':')),
        None => match host.split_once(':') {
            Some((name, port)) if !port.contains(':') => (name, Some(port)),
            _ => return Ok((host, None)),
        },
    };
    port.and_then(|p| p.parse().ok())
        .map(|p| (name, Some(p)))
        .ok_or_else(|| format!("host {host:?} is not a host name, a glob or a /regex/"))
}

/// `/regex/`, or a glob where `*` is any run of characters and `?` one character. Both cover
/// the whole host.
fn host_regex(pattern: &str) -> Result<Regex, String> {
    let bad = |e: &str| format!("bad host pattern {pattern:?}: {e}");
    let build = |re: &str| {
        RegexBuilder::new(re)
            .case_insensitive(true)
            .build()
            .map_err(|e| bad(&e.to_string()))
    };
    if let Some(inner) = regex_source(pattern) {
        // On its own first, so that `a)|(b` cannot escape the group.
        build(inner)?;
        return build(&format!("^(?:{inner})$"));
    }
    let host = if pattern.contains(['*', '?']) {
        let glob = pattern.trim_start_matches('[').trim_end_matches(']');
        let glob = glob.strip_suffix('.').unwrap_or(glob);
        (!glob.contains(not_in_host))
            .then(|| ascii_labels(glob))
            .flatten()
    } else {
        canonical_host(pattern)
    };
    let host =
        host.ok_or_else(|| bad("not a host name (write an international name in its xn-- form)"))?;
    let glob = regex::escape(&host);
    build(&format!(
        "^{}$",
        glob.replace(r"\*", ".*").replace(r"\?", ".")
    ))
}

fn not_in_host(c: char) -> bool {
    "/\\@#[]".contains(c) || c.is_whitespace() || c.is_control()
}

/// One spelling per host: lower case, no brackets or trailing dot, addresses in their usual
/// form, international names in punycode. `None` for what cannot be a host.
fn canonical_host(host: &str) -> Option<String> {
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    let host = host.strip_suffix('.').unwrap_or(host);
    if host.is_empty() || host.len() > 1024 || host.contains(not_in_host) || host.contains('?') {
        return None;
    }
    if host.contains(':') {
        let (address, zone) = match host.split_once('%') {
            Some((a, z)) => (a, Some(z)),
            None => (host, None),
        };
        let ip = IpAddr::V6(address.parse::<Ipv6Addr>().ok()?).to_canonical();
        return Some(match zone {
            None => ip.to_string(),
            Some(zone) => format!("{ip}%{}", zone.to_ascii_lowercase()),
        });
    }
    if let Some(ip) = loose_ipv4(host) {
        return Some(ip.to_string());
    }
    ascii_labels(host).filter(|h| h.len() <= 253)
}

/// The forms resolvers read as an IPv4 address: `127.1`, `0x7f000001`, `2130706433`, `0177.0.0.1`.
fn loose_ipv4(host: &str) -> Option<Ipv4Addr> {
    let number = |s: &str| -> Option<u64> {
        let (digits, radix) = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
            Some(hex) => (hex, 16),
            None if s.len() > 1 && s.starts_with('0') => (&s[1..], 8),
            None => (s, 10),
        };
        if !digits.chars().all(|c| c.is_digit(radix)) {
            return None;
        }
        u64::from_str_radix(digits, radix).ok()
    };
    let parts: Vec<u64> = host.split('.').map(number).collect::<Option<_>>()?;
    let (&last, first) = parts.split_last()?;
    if first.len() > 3 || first.iter().any(|&p| p > 255) || last >> (8 * (4 - first.len())) != 0 {
        return None;
    }
    let high = first
        .iter()
        .enumerate()
        .fold(0, |sum, (i, p)| sum | p << (24 - 8 * i));
    Some(Ipv4Addr::from((high | last) as u32))
}

/// Lower case, with international labels in punycode. Labels must not be empty.
fn ascii_labels(host: &str) -> Option<String> {
    let labels: Option<Vec<String>> = host
        .split('.')
        .map(|label| {
            if label.is_ascii() {
                return (!label.is_empty()).then(|| label.to_ascii_lowercase());
            }
            let lower: Vec<char> = label.chars().flat_map(char::to_lowercase).collect();
            let known = |&c: &char| c.is_ascii_alphanumeric() || c == '-' || stands_for_itself(c);
            if !lower.iter().all(known) {
                return None;
            }
            punycode(&lower).map(|p| format!("xn--{p}"))
        })
        .collect();
    Some(labels?.join("."))
}

/// Letters that IDNA keeps as they are once in lower case. Everything else (combining marks,
/// ligatures, full-width forms, scripts not listed) would need the Unicode mapping tables, and
/// a wrong guess would make an exclude miss.
fn stands_for_itself(c: char) -> bool {
    let known = matches!(c,
        '\u{df}'..='\u{24f}' | '\u{370}'..='\u{52f}' | '\u{5d0}'..='\u{5ea}'
        | '\u{620}'..='\u{64a}' | '\u{3041}'..='\u{3096}' | '\u{30a1}'..='\u{30fa}'
        | '\u{30fc}' | '\u{4e00}'..='\u{9fff}' | '\u{ac00}'..='\u{d7a3}');
    let mapped = matches!(c,
        '\u{132}' | '\u{133}' | '\u{13f}' | '\u{140}' | '\u{149}' | '\u{17f}'
        | '\u{1c4}'..='\u{1cc}' | '\u{1f1}'..='\u{1f3}' | '\u{37a}' | '\u{3d0}'..='\u{3d6}'
        | '\u{3f0}'..='\u{3f2}' | '\u{3f4}' | '\u{3f5}' | '\u{3f9}');
    known && !mapped && c.is_alphanumeric()
}

/// RFC 3492.
fn punycode(input: &[char]) -> Option<String> {
    const BASE: u32 = 36;
    let digit = |d: u32| {
        (if d < 26 {
            b'a' + d as u8
        } else {
            b'0' + (d - 26) as u8
        }) as char
    };
    let mut out: String = input.iter().filter(|c| c.is_ascii()).collect();
    let basic = out.len() as u32;
    if basic > 0 {
        out.push('-');
    }
    let (mut n, mut delta, mut bias, mut done) = (128u32, 0u32, 72u32, basic);
    while (done as usize) < input.len() {
        let next = input.iter().map(|&c| c as u32).filter(|&c| c >= n).min()?;
        delta = delta.checked_add((next - n).checked_mul(done + 1)?)?;
        n = next;
        for &c in input {
            let c = c as u32;
            if c < n {
                delta = delta.checked_add(1)?;
            }
            if c != n {
                continue;
            }
            let (mut q, mut k) = (delta, BASE);
            loop {
                let t = k.saturating_sub(bias).clamp(1, 26);
                if q < t {
                    break;
                }
                out.push(digit(t + (q - t) % (BASE - t)));
                q = (q - t) / (BASE - t);
                k += BASE;
            }
            out.push(digit(q));
            delta /= if done == basic { 700 } else { 2 };
            delta += delta / (done + 1);
            k = 0;
            while delta > 455 {
                delta /= BASE - 1;
                k += BASE;
            }
            bias = k + 36 * delta / (delta + 38);
            delta = 0;
            done += 1;
        }
        delta = delta.checked_add(1)?;
        n += 1;
    }
    Some(out)
}

// ---- paths ----

/// Longest path, and most layers of percent encoding, an exclude looks through.
const MAX_PATH: usize = 8 << 10;
const MAX_LAYERS: usize = 5;

fn percent_decode(b: &[u8]) -> Vec<u8> {
    let hex = |i: usize| b.get(i).and_then(|c| (*c as char).to_digit(16));
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if let (b'%', Some(high), Some(low)) = (b[i], hex(i + 1), hex(i + 2)) {
            out.push((high * 16 + low) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

/// The standard reading: split at `/`, decode each segment once, drop empty ones, resolve
/// dots. An encoded slash stays inside its segment. `None` when the target is not a path.
fn plain_segments(path: &str) -> Option<Vec<Vec<u8>>> {
    let path = path.split('?').next().unwrap_or_default();
    path.starts_with('/')
        .then(|| segments(path.as_bytes(), false, false))
}

/// The segments of a path that starts with `/`. `params`: `;x` is not part of a name. `empty`:
/// `//` holds an empty segment, which `..` can remove (it is never in the result).
fn segments(path: &[u8], params: bool, empty: bool) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for segment in path.split(|&b| b == b'/').skip(1) {
        let mut segment = percent_decode(segment);
        if params && let Some(end) = segment.iter().position(|&b| b == b';') {
            segment.truncate(end);
        }
        match segment.as_slice() {
            b"" if empty => out.push(segment),
            b"" | b"." => {}
            b".." => {
                out.pop();
            }
            _ => out.push(segment),
        }
    }
    out.retain(|s| !s.is_empty());
    out
}

fn rooted(prefix: &str) -> Result<String, String> {
    let prefix = prefix.trim();
    if prefix.contains(['?', '#']) {
        return Err(format!(
            "path_prefix {prefix:?} must be a path, without ? or #"
        ));
    }
    Ok(format!("/{}", prefix.strip_prefix('/').unwrap_or(prefix)))
}

fn include_prefix(prefix: &str) -> Result<Vec<Vec<u8>>, String> {
    Ok(plain_segments(&rooted(prefix)?).unwrap_or_default())
}

fn exclude_prefixes(prefix: &str) -> Result<Vec<Vec<String>>, String> {
    let texts = path_readings(&rooted(prefix)?)
        .ok_or_else(|| format!("path_prefix {prefix:?} is too long or too deeply encoded"))?;
    let mut out: Vec<Vec<String>> = Vec::new();
    for text in texts {
        let names = walk(&text, false, false, &mut |_, _| false).0;
        if names.is_empty() {
            return Ok(Vec::new());
        }
        if !out.contains(&names) {
            out.push(names);
        }
    }
    Ok(out)
}

/// The texts a server may take for the path: after each layer of decoding, with a backslash
/// as a separator or not, cut at a decoded `?` or `#` or not. `None` past the limits. Bytes,
/// because one character may be decoded in two steps.
fn path_readings(target: &str) -> Option<Vec<Vec<u8>>> {
    let mut path = target.split('?').next().unwrap_or_default();
    if !path.starts_with('/')
        && let Some((_, rest)) = path.split_once("://")
    {
        path = &rest[rest.find(['/', '\\']).unwrap_or(rest.len())..];
    }
    if path.len() > MAX_PATH {
        return None;
    }
    let mut layer = path.as_bytes().to_vec();
    if layer.first() != Some(&b'/') {
        layer.insert(0, b'/');
    }
    let mut out: Vec<Vec<u8>> = Vec::new();
    for _ in 0..=MAX_LAYERS {
        let end = layer.iter().position(|b| matches!(b, b'?' | b'#'));
        for text in [&layer[..], &layer[..end.unwrap_or(layer.len())]] {
            let mut slashed = text.to_vec();
            for b in slashed.iter_mut().filter(|b| **b == b'\\') {
                *b = b'/';
            }
            for text in [text.to_vec(), slashed] {
                if !out.contains(&text) {
                    out.push(text);
                }
            }
        }
        let next = percent_decode(&layer);
        if next == layer {
            return Some(out);
        }
        layer = next;
    }
    None
}

/// Walk the segments with a stack of names, calling `at` with the stack and the number of
/// names in it after each push; stops when it says so. `params`: `;x` is not part of a name.
/// `empty`: `//` holds an empty segment, which `..` can pop.
fn walk(
    text: &[u8],
    params: bool,
    empty: bool,
    at: &mut dyn FnMut(&[String], usize) -> bool,
) -> (Vec<String>, bool) {
    let junk = |c: char| c.is_whitespace() || c.is_control();
    let mut stack: Vec<String> = Vec::new();
    let mut names = 0;
    for segment in text.split(|&b| b == b'/').skip(1) {
        let segment = String::from_utf8_lossy(&percent_decode(segment)).to_lowercase();
        let mut name = segment.split('\0').next().unwrap_or_default();
        if params {
            name = name.split(';').next().unwrap_or_default();
        }
        match name.trim_end_matches(junk) {
            "." => {}
            ".." => {
                if stack.pop().is_some_and(|s| !s.is_empty()) {
                    names -= 1;
                }
            }
            // Windows ignores dots and spaces at the end of a name.
            name => match name.trim_end_matches(|c| c == '.' || junk(c)) {
                "" if empty => stack.push(String::new()),
                "" => {}
                name => {
                    stack.push(name.to_string());
                    names += 1;
                    if at(&stack, names) {
                        return (stack, true);
                    }
                }
            },
        }
    }
    (stack, false)
}

/// Whether some reading of the text enters one of the folders, even if `..` leaves it again.
fn visits(text: &[u8], prefixes: &[Vec<String>]) -> bool {
    let mut enters = |stack: &[String], names: usize| {
        // The stack grows by one name, so being below a folder means having been at it.
        prefixes
            .iter()
            .any(|p| p.len() == names && stack.iter().filter(|s| !s.is_empty()).eq(p.iter()))
    };
    [false, true].into_iter().any(|params| {
        [false, true].into_iter().any(|empty| {
            (!params || text.iter().any(|b| matches!(b, b';' | b'%')))
                && (!empty || text.windows(2).any(|w| w == b"//"))
                && walk(text, params, empty, &mut enters).1
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn punycode_matches_known_names() {
        for (name, ascii) in [
            ("münchen.test", "xn--mnchen-3ya.test"),
            ("MÜNCHEN.test", "xn--mnchen-3ya.test"),
            ("bücher.example", "xn--bcher-kva.example"),
            ("例え.テスト", "xn--r8jz45g.xn--zckzah"),
            ("пример.испытание", "xn--e1afmkfd.xn--80akhbyknj4f"),
            ("한국.test", "xn--3e0b707e.test"),
        ] {
            assert_eq!(canonical_host(name).as_deref(), Some(ascii), "{name}");
        }
        // Would need the mapping tables: refused, not guessed.
        for name in ["mu\u{308}nchen.test", "ｌab.test", "ﬁ.test", "a。b"] {
            assert_eq!(canonical_host(name), None, "{name}");
        }
    }

    #[test]
    fn hostile_paths_are_cheap() {
        let s = CompiledScope::new(Scope {
            include: vec![ScopeRule {
                host: "*".into(),
                ..Default::default()
            }],
            exclude: vec![ScopeRule {
                path_prefix: "/a/a/b".into(),
                ..Default::default()
            }],
        })
        .unwrap();
        for unit in ["/a;%5c%2f", "/", "//a/..", "%25", "/%23\\..;"] {
            let path = format!("/{}", unit.repeat(MAX_PATH / unit.len() - 1));
            let start = std::time::Instant::now();
            s.matches("http", "x", 80, &path);
            assert!(
                start.elapsed().as_secs() < 2,
                "{unit}: {:?}",
                start.elapsed()
            );
        }
    }
}
