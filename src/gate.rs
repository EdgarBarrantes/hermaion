//! Checks made before Hermaion itself sends anything: a sane target (rule 9), never Hermaion's
//! own listeners (rule 8) and, for sends asked for over MCP, the scope (rule 4).

use std::io::ErrorKind;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use crate::actions::{ActionError, invalid};
use crate::app::App;
use crate::model::{Settings, Target};
use crate::proxy::upstream::{self, split_authority};
use crate::scope::CompiledScope;

fn refused(message: impl Into<String>) -> ActionError {
    ActionError::Refused(message.into())
}

/// Rule 9. Returns the target with its host in lower case and without IPv6 brackets.
pub fn check_target(target: &Target) -> Result<Target, ActionError> {
    if !matches!(target.scheme.as_str(), "http" | "https") {
        return Err(invalid("target.scheme must be http or https"));
    }
    if target.host.is_empty() {
        return Err(invalid("target.host is empty"));
    }
    // The sender's own rule, asked before anything is sent instead of once per request.
    if !hermaion_sender::Target::new(hermaion_sender::Scheme::Http, target.host.as_str(), 1)
        .has_valid_host()
    {
        return Err(invalid(
            "target.host must be a host name (letters, digits, - . _; an international name in \
             its xn-- form) or an IP address, without a port or path",
        ));
    }
    let host = target.host.trim_start_matches('[').trim_end_matches(']');
    if target.port == 0 {
        return Err(invalid("target.port must be 1 to 65535"));
    }
    Ok(Target {
        scheme: target.scheme.clone(),
        host: host.to_ascii_lowercase(),
        port: target.port,
    })
}

/// The addresses that were checked. The sender connects to these and looks nothing up, so a
/// name cannot lead somewhere else a moment later.
#[derive(Debug, Default)]
pub struct Checked {
    /// Of the target; empty with an upstream proxy, which resolves the name itself.
    pub connect_to: Vec<SocketAddr>,
    /// Of the upstream proxy; empty without one.
    pub proxy_connect_to: Vec<SocketAddr>,
}

pub enum CheckError {
    /// One of our own listeners, or a setting that makes no sense.
    Refused(ActionError),
    /// There is no address to connect to. The text says which name.
    Unresolved(String),
}

/// Longest wait for a name to resolve.
const RESOLVE: Duration = Duration::from_secs(10);

/// Rule 8, judged on the resolved addresses, so every spelling of loopback counts. `settings`
/// are the ones the send will use.
pub async fn refuse_self(
    app: &App,
    settings: &Settings,
    target: &Target,
) -> Result<Checked, CheckError> {
    let own = |what: &str| {
        CheckError::Refused(refused(format!(
            "{what} is one of Hermaion's own listeners; Hermaion never sends to itself"
        )))
    };
    let resolve = async |host: &str, port: u16, what: &str| {
        let found = tokio::time::timeout(RESOLVE, upstream::resolve(app, host, port)).await;
        let why = match found {
            Ok(Ok(addrs)) if !addrs.is_empty() => return Ok(addrs),
            Ok(Err(e)) if e.kind() == ErrorKind::PermissionDenied => return Err(own(what)),
            Ok(Ok(_)) => "it has no address".to_string(),
            Ok(Err(e)) => e.to_string(),
            Err(_) => format!("no answer within {} s", RESOLVE.as_secs()),
        };
        Err(CheckError::Unresolved(format!(
            "cannot resolve {host} ({what}): {why}; nothing was sent"
        )))
    };
    let checked = resolve(&target.host, target.port, "the target").await;
    let Some(proxy) = &settings.upstream_proxy else {
        return Ok(Checked {
            connect_to: checked?,
            ..Checked::default()
        });
    };
    match checked {
        Err(CheckError::Refused(e)) => return Err(CheckError::Refused(e)),
        // The proxy may know the name. On our own ports it could be a name for us.
        Err(CheckError::Unresolved(_))
            if [app.app_addr.port(), app.proxy_addr.port()].contains(&target.port) =>
        {
            return Err(own("the target"));
        }
        _ => {}
    }
    let (host, port) = upstream::parse_proxy(proxy).map_err(|e| CheckError::Refused(invalid(e)))?;
    Ok(Checked {
        proxy_connect_to: resolve(&host, port, "the upstream proxy").await?,
        ..Checked::default()
    })
}

/// Rule 4 for one target. Judges the request bytes, not a description of them: the request
/// line, absolute-form targets, every `Host` line, and requests hidden in the body.
pub struct ScopeGate {
    scope: Arc<CompiledScope>,
    target: Target,
    /// Some rule has a path prefix, so which path a request asks for decides.
    path_matters: bool,
}

impl ScopeGate {
    /// `target` has been through [`check_target`].
    pub fn new(scope: Arc<CompiledScope>, target: &Target) -> Result<ScopeGate, ActionError> {
        if scope.is_empty() {
            return Err(refused(
                "the scope is empty: add the target to the scope before sending over MCP",
            ));
        }
        let path_matters = scope
            .source
            .include
            .iter()
            .chain(&scope.source.exclude)
            .any(|r| r.enabled && !matches!(r.path_prefix.as_str(), "" | "/"));
        Ok(ScopeGate {
            scope,
            target: target.clone(),
            path_matters,
        })
    }

    pub fn check(&self, raw: &[u8], updates_length: bool) -> Result<(), ActionError> {
        let t = &self.target;
        let (head, body) = hermaion_sender::split_message(raw);
        let single = is_single_request(head, body, updates_length);
        if self.path_matters && !single {
            return Err(refused(
                "the scope has path rules, and this request is malformed or could be read as \
                 more than one request, so its path cannot be checked",
            ));
        }
        // A server may find other requests in an ambiguous message, so all of it is read then.
        let text = String::from_utf8_lossy(if single { head } else { raw });
        let mut lines = text.split(['\r', '\n']).filter(|l| !l.trim().is_empty());
        let first = lines.next().unwrap_or_default();
        let paths = self.check_request_line(first)?;
        for path in &paths {
            self.require(&t.scheme, &t.host, t.port, path)?;
        }
        for line in lines {
            if !single && looks_like_request_line(line) {
                self.check_request_line(line)?;
            }
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let name: String = name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect();
            if name.eq_ignore_ascii_case("host") {
                self.check_host(value.trim(), &paths)?;
            }
        }
        Ok(())
    }

    fn require(&self, scheme: &str, host: &str, port: u16, path: &str) -> Result<(), ActionError> {
        if self.scope.matches_however_read(scheme, host, port, path) {
            return Ok(());
        }
        Err(refused(format!(
            "{scheme}://{}{path} is out of scope",
            upstream::authority(host, port, 0)
        )))
    }

    /// Returns the paths asked for, all of which have to be in scope.
    fn check_request_line(&self, line: &str) -> Result<Vec<String>, ActionError> {
        let mut paths = Vec::new();
        for (i, token) in line.split_whitespace().enumerate() {
            if let Some((scheme, rest)) = absolute(token) {
                // Only `/` ends the host: with ? # or \ parsers disagree, so those are refused.
                let end = rest.find('/').unwrap_or(rest.len());
                let (authority, path) = rest.split_at(end);
                let scheme = scheme.to_ascii_lowercase();
                let default = match scheme.as_str() {
                    "http" => 80,
                    "https" => 443,
                    _ => {
                        return Err(refused(format!(
                            "the request line asks for a {scheme} URL, which is out of scope"
                        )));
                    }
                };
                let (host, port) = plain_authority(authority, default)
                    .ok_or_else(|| refused("the request line names a host that is unclear"))?;
                let path = if path.is_empty() { "/" } else { path };
                self.require(&scheme, &host, port, path)?;
                paths.push(path.into());
            } else if i == 1 {
                match token {
                    "*" => paths.push("/".into()),
                    t if t.starts_with('/') => paths.push(t.into()),
                    _ => {
                        return Err(refused(
                            "over MCP the request target must be a path starting with / or a \
                             full URL that is in scope",
                        ));
                    }
                }
            }
        }
        if paths.is_empty() {
            paths.push("/".into());
        }
        Ok(paths)
    }

    fn check_host(&self, value: &str, paths: &[String]) -> Result<(), ActionError> {
        let t = &self.target;
        if value.is_empty() {
            return Ok(());
        }
        let (host, port) = plain_authority(value, t.port)
            .ok_or_else(|| refused("the Host header is unclear, so its scope is too"))?;
        for path in paths {
            self.require(&t.scheme, &host, port, path)
                .map_err(|e| refused(format!("the Host header names another host: {e}")))?;
        }
        Ok(())
    }
}

/// `scheme://rest`.
fn absolute(token: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = token.split_once("://")?;
    (!scheme.is_empty() && !scheme.contains(['/', '?', '#', '\\'])).then_some((scheme, rest))
}

/// `host[:port]` with nothing in it that two parsers could read differently.
fn plain_authority(text: &str, default_port: u16) -> Option<(String, u16)> {
    let plain = |c: char| c.is_alphanumeric() || "-._:[]".contains(c);
    text.chars()
        .all(plain)
        .then(|| split_authority(text, Some(default_port)))?
}

fn looks_like_request_line(line: &str) -> bool {
    line.split_whitespace()
        .skip(1)
        .any(|t| t.starts_with("HTTP/"))
        && !line.starts_with("HTTP/")
}

/// Whether every server would read these bytes as exactly one request.
fn is_single_request(head: &[u8], body: &[u8], updates_length: bool) -> bool {
    let Ok(text) = std::str::from_utf8(head) else {
        return false;
    };
    let bare_cr = head
        .iter()
        .enumerate()
        .any(|(i, &b)| b == b'\r' && head.get(i + 1) != Some(&b'\n'));
    if bare_cr || !(text.ends_with("\n\n") || text.ends_with("\n\r\n")) {
        return false;
    }
    let mut lines = text.lines();
    let parts: Vec<&str> = lines.next().unwrap_or_default().split(' ').collect();
    let [method, target, version] = parts[..] else {
        return false;
    };
    if method.is_empty()
        || !method
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
        || target.is_empty()
        || target.contains(|c: char| c.is_whitespace() || c.is_control())
        || !matches!(version, "HTTP/1.1" | "HTTP/1.0" | "HTTP/2" | "HTTP/2.0")
    {
        return false;
    }
    let mut lengths = Vec::new();
    for line in lines.filter(|l| !l.is_empty()) {
        let Some((name, value)) = line.split_once(':') else {
            return false;
        };
        if name.is_empty() || name.contains(|c: char| c.is_whitespace() || c.is_control()) {
            return false;
        }
        match name.to_ascii_lowercase().as_str() {
            "transfer-encoding" => return false,
            "content-length" => lengths.push(value.trim()),
            _ => {}
        }
    }
    let length_ok = match lengths[..] {
        [] => body.is_empty() || updates_length,
        [_] if updates_length => true,
        [value] => value == body.len().to_string(),
        _ => false,
    };
    // Servers that ignore a body would read a request inside it as the next one.
    length_ok
        && !String::from_utf8_lossy(body)
            .split(['\r', '\n'])
            .any(looks_like_request_line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::{Scope, ScopeRule};

    fn rule(host: &str, path: &str) -> ScopeRule {
        ScopeRule {
            host: host.into(),
            path_prefix: path.into(),
            ..Default::default()
        }
    }

    fn gate(include: Vec<ScopeRule>, exclude: Vec<ScopeRule>) -> ScopeGate {
        let scope = CompiledScope::new(Scope { include, exclude }).unwrap();
        let target = Target {
            scheme: "http".into(),
            host: "lab.test".into(),
            port: 8080,
        };
        ScopeGate::new(Arc::new(scope), &target).unwrap()
    }

    #[test]
    fn host_scope() {
        let g = gate(vec![rule("lab.test", "")], vec![]);
        let ok = |raw: &str| g.check(raw.as_bytes(), true).is_ok();
        for raw in [
            "GET / HTTP/1.1\r\nHost: lab.test\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: LAB.test:8080\r\n\r\n",
            "GET http://lab.test/x HTTP/1.1\r\nHost: lab.test\r\n\r\n",
            "GET /?u=http://evil.test/ HTTP/1.1\r\nHost: lab.test\r\n\r\n",
            "OPTIONS * HTTP/1.1\r\nHost: lab.test\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: lab.test\r\nUser-Agent: x HTTP/2\r\n\r\n",
            // Malformed is fine as long as no other host is named.
            "GET / HTTP/1.1\r\nBroken line\r\nTransfer-Encoding : chunked\r\n\r\n0\r\n\r\nX",
            "POST / HTTP/1.1\r\nHost: lab.test\r\n\r\nHost: evil.test",
        ] {
            assert!(ok(raw), "{raw:?}");
        }
        for raw in [
            "GET / HTTP/1.1\r\nHost: evil.test\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: lab.test\r\nhost : evil.test\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: lab.test\r\nX: y\rHost: evil.test\r\n\r\n",
            "GET / HTTP/1.1\r\n Host: evil.test\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: lab.test@evil.test\r\n\r\n",
            "GET http://evil.test/ HTTP/1.1\r\nHost: lab.test\r\n\r\n",
            "GET HTTP://lab.test@evil.test/ HTTP/1.1\r\nHost: lab.test\r\n\r\n",
            "GET http://lab.test\\@evil.test/ HTTP/1.1\r\nHost: lab.test\r\n\r\n",
            "GET http://lab.test#@evil.test/ HTTP/1.1\r\nHost: lab.test\r\n\r\n",
            "GET  http://evil.test/ HTTP/1.1\r\nHost: lab.test\r\n\r\n",
            "\r\n\r\nGET http://evil.test/ HTTP/1.1\r\n\r\n",
            "GET evil.test/ HTTP/1.1\r\nHost: lab.test\r\n\r\n",
            "GET @evil.test/ HTTP/1.1\r\nHost: lab.test\r\n\r\n",
            "CONNECT evil.test:443 HTTP/1.1\r\nHost: lab.test\r\n\r\n",
            "GET ftp://lab.test/ HTTP/1.1\r\nHost: lab.test\r\n\r\n",
            // A second request behind the first.
            "GET / HTTP/1.1\r\nHost: lab.test\r\n\r\nGET / HTTP/1.1\r\nHost: evil.test\r\n\r\n",
            "POST / HTTP/1.1\r\nHost: lab.test\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n\
             GET http://evil.test/ HTTP/1.1\r\n\r\n",
        ] {
            assert!(!ok(raw), "{raw:?}");
        }
    }

    #[test]
    fn path_scope() {
        let g = gate(
            vec![rule("lab.test", "/app")],
            vec![rule("lab.test", "/app/logout")],
        );
        let get = |path: &str| {
            let raw = format!("GET {path} HTTP/1.1\r\nHost: lab.test\r\n\r\n");
            g.check(raw.as_bytes(), true).is_ok()
        };
        for path in [
            "/app",
            "/app/x?q=/../admin",
            "/app/a/../b",
            "http://lab.test/app/",
        ] {
            assert!(get(path), "{path}");
        }
        for path in [
            "/admin",
            "/app/../admin",
            "/app/%2e%2e/admin",
            "/app/%252e%252e/admin",
            "/app/..;/admin",
            "/app/..\\admin",
            "/app//logout",
            "/app/./logout",
            "/app/%6cogout",
            "*",
            "http://lab.test/admin",
        ] {
            assert!(!get(path), "{path}");
        }
        // Anything that could hold a second path is refused outright.
        for raw in [
            "GET /app HTTP/1.1\r\nHost: lab.test\r\n\r\nGET /admin HTTP/1.1\r\n\r\n",
            "GET /app x HTTP/1.1\r\nHost: lab.test\r\n\r\n",
            "POST /app HTTP/1.1\r\nHost: lab.test\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
        ] {
            assert!(g.check(raw.as_bytes(), true).is_err(), "{raw:?}");
        }
        let short = "POST /app HTTP/1.1\r\nHost: lab.test\r\nContent-Length: 1\r\n\r\nab";
        assert!(g.check(short.as_bytes(), true).is_ok());
        assert!(g.check(short.as_bytes(), false).is_err());
    }

    fn gets(g: &ScopeGate, path: &str) -> bool {
        let raw = format!("GET {path} HTTP/1.1\r\nHost: lab.test\r\n\r\n");
        g.check(raw.as_bytes(), true).is_ok()
    }

    #[test]
    fn an_included_folder_cannot_be_left_in_any_spelling() {
        let g = gate(vec![rule("lab.test", "/app")], vec![]);
        for path in [
            "/app/..%2fadmin",
            "/app/..%2Fadmin",
            "/app/%2e%2e/admin",
            "/app/%2e%2e%2fadmin",
            "/app/..;/admin",
            "/app/..;x=1/admin",
            "/app/%2e%2e;/admin",
            "/app/..%3b/admin",
            "/app/..%5cadmin",
            "/app/..%255cadmin",
            "/app/..%252fadmin",
            "/app/..%25252fadmin",
            "/app/..%2525252fadmin",
            "/app/..%252525252fadmin",
            // More layers than are looked through.
            "/app/..%25252525252525252fadmin",
            "/app/x%2f..%2f..%2fadmin",
            "/app/..%2fAPP/x",
            "/x//../app",
            "http://lab.test/app/..%2fadmin",
        ] {
            assert!(!gets(&g, path), "{path}");
        }
        for path in [
            "/app/a%2fb",
            "/app/a;v=1/b",
            "/app/caf%E9?x=..%2f..",
            "/app/a//b",
        ] {
            assert!(gets(&g, path), "{path}");
        }
        // An include of the whole host has nothing to leave.
        let g = gate(vec![rule("lab.test", "")], vec![]);
        for path in ["/..%2fadmin", "/%25252525252525252f", "/x//../app"] {
            assert!(gets(&g, path), "{path}");
        }
    }

    /// The spellings of tests/scope.rs.
    #[test]
    fn an_excluded_folder_is_closed_in_every_spelling() {
        let g = gate(vec![rule("lab.test", "")], vec![rule("", "/admin")]);
        for path in [
            "/admin",
            "/admin/",
            "/admin?x",
            "/admin/delete",
            "//admin/delete",
            "/./admin/delete",
            "/%61dmin/delete",
            "/%2561dmin/delete",
            "/x/../admin/delete",
            "/x/%2e%2e/admin/delete",
            "/x/..%2fadmin",
            "/x/..;/admin",
            "/ADMIN/delete",
            "/;/admin/delete",
            "/admin;v=1/delete",
            "/admin%2fdelete",
            "/admin%252fdelete",
            "/admin%5cdelete",
            "/\\admin",
            "\\admin",
            "/x\\..\\admin",
            "/admin%00.png",
            "/admin%20",
            "/admin./x",
            "/admin#x",
            "/x#/../admin",
            "/admin%3Fx",
            "/admin/../public",
            "http://lab.test/admin",
            "http://lab.test\\admin",
            "/%2525252525252561",
        ] {
            assert!(!gets(&g, path), "{path}");
        }
        for path in [
            "/",
            "/administrator",
            "/x/admin",
            "/public?next=/admin",
            "/caf%E9",
        ] {
            assert!(gets(&g, path), "{path}");
        }
    }
}
