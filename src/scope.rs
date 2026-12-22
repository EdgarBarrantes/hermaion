//! Scope rules. An empty include list means nothing is in scope.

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

struct Compiled {
    scheme: Option<String>,
    host: Regex,
    port: Option<u16>,
    path_prefix: String,
}

impl Compiled {
    fn matches(&self, scheme: &str, host: &str, port: u16, path: &str) -> bool {
        self.scheme.as_deref().is_none_or(|s| s == scheme)
            && self.port.is_none_or(|p| p == port)
            && path.starts_with(&self.path_prefix)
            && self.host.is_match(host)
    }
}

/// Scope with its patterns compiled, for the proxy path.
#[derive(Default)]
pub struct CompiledScope {
    pub source: Scope,
    include: Vec<Compiled>,
    exclude: Vec<Compiled>,
}

impl CompiledScope {
    pub fn new(source: Scope) -> Result<Self, String> {
        let compile = |rules: &[ScopeRule]| -> Result<Vec<Compiled>, String> {
            rules
                .iter()
                .filter(|r| r.enabled && !r.host.is_empty())
                .map(|r| {
                    Ok(Compiled {
                        scheme: (r.scheme != "any").then(|| r.scheme.clone()),
                        host: host_regex(&r.host)?,
                        port: r.port,
                        path_prefix: r.path_prefix.clone(),
                    })
                })
                .collect()
        };
        Ok(CompiledScope {
            include: compile(&source.include)?,
            exclude: compile(&source.exclude)?,
            source,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.include.is_empty()
    }

    pub fn matches(&self, scheme: &str, host: &str, port: u16, path: &str) -> bool {
        // A trailing dot names the same host, so it must not slip past an exclude.
        let host = host.trim_end_matches('.');
        self.include
            .iter()
            .any(|r| r.matches(scheme, host, port, path))
            && !self
                .exclude
                .iter()
                .any(|r| r.matches(scheme, host, port, path))
    }
}

/// `/regex/`, or a glob where `*` is any run of characters and `?` one character.
fn host_regex(pattern: &str) -> Result<Regex, String> {
    let re = match pattern.strip_prefix('/').and_then(|p| p.strip_suffix('/')) {
        Some(inner) => inner.to_string(),
        None => {
            let glob = regex::escape(pattern.trim_start_matches('[').trim_end_matches(']'));
            format!("^{}$", glob.replace(r"\*", ".*").replace(r"\?", "."))
        }
    };
    RegexBuilder::new(&re)
        .case_insensitive(true)
        .build()
        .map_err(|e| format!("bad host pattern {pattern:?}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(host: &str) -> ScopeRule {
        ScopeRule {
            host: host.into(),
            ..Default::default()
        }
    }

    #[test]
    fn glob_regex_and_exclude() {
        let s = CompiledScope::new(Scope {
            include: vec![rule("*.lab.test"), rule("/^10\\.0\\.0\\.\\d+$/")],
            exclude: vec![rule("admin.lab.test")],
        })
        .unwrap();
        assert!(s.matches("http", "A.lab.test", 80, "/"));
        assert!(s.matches("https", "10.0.0.7", 443, "/"));
        assert!(!s.matches("http", "lab.test", 80, "/"));
        assert!(!s.matches("http", "admin.lab.test.", 80, "/"));
        assert!(!CompiledScope::default().matches("http", "x", 80, "/"));
    }
}
