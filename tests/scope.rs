//! What a scope rule covers, whatever spelling a request uses.

use hermaion::scope::{CompiledScope, Scope, ScopeRule};

fn rule(host: &str, path: &str) -> ScopeRule {
    ScopeRule {
        host: host.into(),
        path_prefix: path.into(),
        ..Default::default()
    }
}

fn scope(include: Vec<ScopeRule>, exclude: Vec<ScopeRule>) -> CompiledScope {
    CompiledScope::new(Scope { include, exclude }).unwrap()
}

#[track_caller]
fn check(s: &CompiledScope, host: &str, path: &str, expected: bool) {
    assert_eq!(
        s.matches("http", host, 80, path),
        expected,
        "{host:?} {path:?}"
    );
}

#[test]
fn include_paths() {
    for prefix in ["/app", "/app/", "app", "/%61pp", "//x/../app"] {
        let s = scope(vec![rule("lab.test", prefix)], vec![]);
        for path in [
            "/app",
            "/app/",
            "/app/x",
            "/app?q=/../admin",
            "//app",
            "/./app",
            "/%61pp/x",
            "/x/../app",
            "/app/%2e/x",
        ] {
            check(&s, "lab.test", path, true);
        }
        for path in [
            "/application",
            "/app/../admin",
            "/app/%2e%2e/admin",
            "/App",
            "/",
            "/app%2fx",
            "app",
            "*",
            "",
            "http://other.test/app",
        ] {
            check(&s, "lab.test", path, false);
        }
    }
    let all = scope(vec![rule("lab.test", "/")], vec![]);
    for path in ["/", "/x", "*", ""] {
        check(&all, "lab.test", path, true);
    }
}

#[test]
fn exclude_paths_in_every_spelling() {
    let s = scope(vec![rule("lab.test", "")], vec![rule("", "/admin")]);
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
        // More layers than are looked through.
        "/%2525252525252561",
    ] {
        check(&s, "lab.test", path, false);
    }
    for path in [
        "/",
        "*",
        "/administrator",
        "/x/admin",
        "/public?next=/admin",
        "/a/../b",
        "/caf%E9",
        "/a%20b",
        "http://lab.test/public",
    ] {
        check(&s, "lab.test", path, true);
    }
    check(&s, "lab.test", &format!("/{}", "a".repeat(10_000)), false);
    let cafe = scope(vec![rule("*", "")], vec![rule("*", "/café")]);
    for path in ["/caf%C3%A9", "/caf%C3%25A9", "/CAF%25C3%A9"] {
        check(&cafe, "x", path, false);
    }
    // The spelling of the rule does not matter either.
    for prefix in ["/a/b", "/A%2fb/", "/a\\b", "a//b", "/a/%2562", "/z/../a/b"] {
        let s = scope(vec![rule("*", "")], vec![rule("*", prefix)]);
        check(&s, "x", "/a/b/c", false);
        check(&s, "x", "/a/bc", true);
    }
}

#[test]
fn hosts() {
    let s = scope(vec![rule("Lab.test.", "")], vec![]);
    for host in ["lab.test", "LAB.TEST", "lab.test."] {
        check(&s, host, "/", true);
    }
    for host in [
        "lab.test..",
        "xlab.test",
        "lab.test.evil.net",
        "lab.test\n",
        "lab.test\0",
        "lab.test:80",
        "lab.test@evil.net",
        "",
    ] {
        check(&s, host, "/", false);
    }
    // A regex covers the whole host, also with alternatives in it.
    for pattern in ["/lab\\.test/", "/x|lab\\.test/", "/^lab\\.test$/"] {
        let s = scope(vec![rule(pattern, "")], vec![]);
        check(&s, "lab.test", "/", true);
        check(&s, "LAB.test", "/", true);
        for host in [
            "lab.test.evil.net",
            "evil-lab.test",
            "notlab.testing.example",
        ] {
            check(&s, host, "/", false);
        }
    }
    let s = scope(vec![rule("*.lab.test", ""), rule("lab?", "")], vec![]);
    for (host, expected) in [
        ("a.lab.test", true),
        ("a.b.lab.test", true),
        ("lab1", true),
        ("lab.test", false),
        ("lab12", false),
        ("evil.net/.lab.test", false),
        ("evil.net#.lab.test", false),
        ("evil.net\\.lab.test", false),
    ] {
        check(&s, host, "/", expected);
    }
}

#[test]
fn one_host_has_one_spelling() {
    // Each group names the same host: any of them as an exclude covers all the others.
    for group in [
        &[
            "münchen.test",
            "MÜNCHEN.test",
            "xn--mnchen-3ya.test",
            "XN--MNCHEN-3YA.test.",
        ][..],
        &[
            "127.0.0.1",
            "127.1",
            "2130706433",
            "0x7f.1",
            "0177.0.0.1",
            "[::ffff:127.0.0.1]",
        ],
        &["[::1]", "::1", "0:0:0:0:0:0:0:1"],
    ] {
        for rule_host in group {
            let include = scope(vec![rule(rule_host, "")], vec![]);
            let exclude = scope(vec![rule("*", "")], vec![rule(rule_host, "")]);
            for host in group {
                check(&include, host, "/", true);
                check(&exclude, host, "/", false);
            }
            check(&include, "other.test", "/", false);
            check(&exclude, "other.test", "/", true);
        }
    }
    let s = scope(vec![rule("*.münchen.test", "")], vec![]);
    check(&s, "a.xn--mnchen-3ya.test", "/", true);
}

#[test]
fn ports_and_schemes() {
    let mut r = rule("lab.test", "");
    r.scheme = "HTTPS".into();
    let s = scope(vec![r.clone()], vec![]);
    assert!(s.matches("https", "lab.test", 443, "/"));
    assert!(
        s.matches("https", "lab.test", 8443, "/"),
        "no port is every port"
    );
    assert!(!s.matches("http", "lab.test", 80, "/"));
    r.port = Some(443);
    let s = scope(vec![r], vec![]);
    assert!(
        s.matches("https", "lab.test", 0, "/"),
        "default port filled in"
    );
    assert!(!s.matches("https", "lab.test", 8443, "/"));
    for host in ["lab.test:8080", "[::1]:8080"] {
        let s = scope(vec![rule(host, "")], vec![]);
        let name = host.strip_suffix(":8080").unwrap();
        assert!(s.matches("http", name, 8080, "/"));
        assert!(!s.matches("http", name, 80, "/"));
    }
}

#[test]
fn rules_that_mean_nothing() {
    let with = |f: fn(&mut ScopeRule)| {
        let mut r = rule("lab.test", "");
        f(&mut r);
        r
    };
    for bad in [
        with(|r| r.scheme = "ftp".into()),
        with(|r| r.host = "http://lab.test".into()),
        with(|r| r.host = "lab.test/admin".into()),
        with(|r| r.host = "*.lab.test/x".into()),
        with(|r| r.host = "mu\u{308}nchen.test".into()),
        with(|r| (r.host, r.port) = ("lab.test:81".into(), Some(80))),
        with(|r| r.path_prefix = "/a?b=c".into()),
    ] {
        let of = |include, exclude| Scope { include, exclude };
        assert!(of(vec![bad.clone()], vec![]).check().is_err(), "{bad:?}");
        assert!(of(vec![], vec![bad.clone()]).check().is_err(), "{bad:?}");
        // Loaded from an old project it fails closed.
        let s = scope(vec![bad.clone()], vec![]);
        assert!(s.is_empty());
        let s = scope(vec![rule("*", "")], vec![bad]);
        check(&s, "lab.test", "/", false);
    }
    // An include without a host is unfinished; an exclude without one is for every host.
    assert!(scope(vec![rule("", "")], vec![]).is_empty());
    let mut off = rule("", "/logout");
    off.enabled = false;
    let s = scope(vec![rule("*", "")], vec![off, rule(" ", "/quit")]);
    check(&s, "lab.test", "/logout", true);
    check(&s, "lab.test", "/quit", false);
    assert!(
        CompiledScope::new(Scope {
            include: vec![rule("/(/", "")],
            exclude: vec![]
        })
        .is_err()
    );
    assert!(
        CompiledScope::new(Scope {
            include: vec![rule("/a)|(b/", "")],
            exclude: vec![]
        })
        .is_err()
    );
}

/// xorshift: the same cases on every run.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }

    fn name(&mut self) -> String {
        let n = 1 + self.below(5);
        (0..n)
            .map(|_| self.pick(&["a", "b", "x", "Q", "7", "-", "_", "~", "é", "+", "p"]))
            .collect()
    }

    /// Percent-encode some of the text, up to three layers deep.
    fn encode(&mut self, text: &str) -> String {
        let mut text = text.to_string();
        for _ in 0..self.below(4) {
            text = text
                .chars()
                .map(|c| {
                    if self.below(4) > 0 {
                        return c.to_string();
                    }
                    let mut b = [0; 4];
                    let lower = self.below(2) == 0;
                    c.encode_utf8(&mut b)
                        .bytes()
                        .map(|b| {
                            if lower {
                                format!("%{b:02x}")
                            } else {
                                format!("%{b:02X}")
                            }
                        })
                        .collect()
                })
                .collect();
        }
        text
    }

    /// Another way to write the same path for some server.
    fn respell(&mut self, names: &[String]) -> String {
        let mut out = String::new();
        for name in names {
            for _ in 0..self.below(3) {
                out += self.pick(&["/", "\\"]);
                out += &match self.below(4) {
                    0 => String::new(),
                    1 => ".".into(),
                    2 => ";v=1".into(),
                    _ => format!("{}{}..", self.name(), self.pick(&["/", "\\"])),
                };
            }
            out += self.pick(&["/", "\\"]);
            out.extend(name.chars().map(|c| match self.below(3) {
                0 => c.to_uppercase().to_string(),
                1 => c.to_lowercase().to_string(),
                _ => c.to_string(),
            }));
            out += self.pick(&["", "", "", ";p", ";a=b;c"]);
        }
        // A first slash that is encoded is no request target any more.
        format!("/{}", self.encode(&out[1..]))
    }
}

#[test]
fn an_excluded_path_is_never_in_scope() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for case in 0..5_000 {
        let names = |rng: &mut Rng, n| (0..n).map(|_| rng.name()).collect::<Vec<_>>();
        let n = 1 + rng.below(3);
        let prefix = names(&mut rng, n);
        let n = rng.below(3);
        let below = names(&mut rng, n);
        let host = rng.pick(&["", "*", "lab.test"]);
        let s = scope(
            vec![rule("*", "")],
            vec![rule(host, &format!("/{}", prefix.join("/")))],
        );
        let path = rng.respell(&[prefix.clone(), below].concat());
        assert!(
            !s.matches("http", "lab.test", 80, &path),
            "case {case}: exclude {prefix:?}, path {path:?}"
        );
    }
}

#[test]
fn unrelated_paths_stay_in_scope() {
    let mut rng = Rng(42);
    for case in 0..3_000 {
        let n = 1 + rng.below(4);
        let names: Vec<String> = (0..n).map(|_| rng.name()).collect();
        // `z` is in no generated name.
        let s = scope(
            vec![rule("*", "")],
            vec![rule("*", &format!("/{}z", names[0]))],
        );
        let path = rng.respell(&names);
        assert!(
            s.matches("http", "lab.test", 80, &path),
            "case {case}: path {path:?}"
        );
    }
}

#[test]
fn include_and_exclude_agree() {
    // Any path an include covers is covered by the same rule as an exclude.
    let mut rng = Rng(7);
    let mut covered = 0;
    for _ in 0..1_000 {
        let n = 1 + rng.below(2);
        let names: Vec<String> = (0..n).map(|_| rng.name()).collect();
        let prefix = format!("/{}", names.join("/"));
        let path = rng.respell(&names);
        let include = scope(vec![rule("*", &prefix)], vec![]);
        let exclude = scope(vec![rule("*", "")], vec![rule("*", &prefix)]);
        if include.matches("http", "x", 80, &path) {
            covered += 1;
            assert!(
                !exclude.matches("http", "x", 80, &path),
                "{prefix} {path:?}"
            );
        }
    }
    assert!(covered > 20, "{covered}");
}
