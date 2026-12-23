use hermaion_sender::{AttackError, AttackMode, Requests, Template};

const TEMPLATE: &str = "u=§name§&p=§pw§;";

fn sets(sets: &[&[&str]]) -> Vec<Vec<String>> {
    sets.iter()
        .map(|s| s.iter().map(|p| p.to_string()).collect())
        .collect()
}

fn run(mode: AttackMode, payloads: &[&[&str]]) -> Vec<(String, String)> {
    let template = Template::parse(TEMPLATE.as_bytes()).unwrap();
    let requests = Requests::new(template, mode, sets(payloads)).unwrap();
    let total = requests.total();
    let out: Vec<_> = requests.collect();
    assert_eq!(out.len() as u64, total);
    out.iter()
        .enumerate()
        .map(|(i, r)| {
            assert_eq!(r.n, i as u64 + 1);
            (
                r.payloads.join(","),
                String::from_utf8(r.request.clone()).unwrap(),
            )
        })
        .collect()
}

fn expect(rows: &[(&str, &str)]) -> Vec<(String, String)> {
    rows.iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

#[test]
fn sniper() {
    assert_eq!(
        run(AttackMode::Sniper, &[&["1", "2"]]),
        expect(&[
            ("1", "u=1&p=pw;"),
            ("2", "u=2&p=pw;"),
            ("1", "u=name&p=1;"),
            ("2", "u=name&p=2;"),
        ])
    );
}

#[test]
fn battering_ram() {
    assert_eq!(
        run(AttackMode::BatteringRam, &[&["1", "", "§"]]),
        expect(&[("1", "u=1&p=1;"), ("", "u=&p=;"), ("§", "u=§&p=§;")])
    );
}

#[test]
fn pitchfork_stops_at_the_shortest() {
    assert_eq!(
        run(AttackMode::Pitchfork, &[&["a", "b", "c"], &["1", "2"]]),
        expect(&[("a,1", "u=a&p=1;"), ("b,2", "u=b&p=2;")])
    );
}

#[test]
fn cluster_bomb_last_set_fastest() {
    assert_eq!(
        run(AttackMode::ClusterBomb, &[&["a", "b"], &["1", "2", "3"]]),
        expect(&[
            ("a,1", "u=a&p=1;"),
            ("a,2", "u=a&p=2;"),
            ("a,3", "u=a&p=3;"),
            ("b,1", "u=b&p=1;"),
            ("b,2", "u=b&p=2;"),
            ("b,3", "u=b&p=3;"),
        ])
    );
}

#[test]
fn huge_cluster_bomb_is_lazy() {
    let template = Template::parse("§§ §§ §§ §§".as_bytes()).unwrap();
    let set: Vec<String> = (0..10_000).map(|i| i.to_string()).collect();
    let mut r = Requests::new(template, AttackMode::ClusterBomb, vec![set; 4]).unwrap();
    assert_eq!(r.total(), 10_000u64.pow(4));
    assert_eq!(r.next().unwrap().request, b"0 0 0 0");
    assert_eq!(
        r.get(r.total() - 1).unwrap().request,
        b"9999 9999 9999 9999"
    );
    assert!(r.get(r.total()).is_none());

    let template = Template::parse("§§§§§§§§§§§§§§§§§§§§".as_bytes()).unwrap();
    assert_eq!(template.positions(), 10);
    let set: Vec<String> = (0..10_000).map(|i| i.to_string()).collect();
    assert_eq!(
        Requests::new(template, AttackMode::ClusterBomb, vec![set; 10]).unwrap_err(),
        AttackError::TooMany
    );
}

#[test]
fn template_parsing() {
    let t = Template::parse(TEMPLATE.as_bytes()).unwrap();
    assert_eq!(t.positions(), 2);
    assert_eq!(t.original(0), Some(&b"name"[..]));
    assert_eq!(t.baseline(), b"u=name&p=pw;");
    // Half a marker and arbitrary bytes are literal.
    let t = Template::parse(b"\xc2\x00\xa7\xff\xc2").unwrap();
    assert_eq!(t.positions(), 0);
    assert_eq!(t.baseline(), b"\xc2\x00\xa7\xff\xc2");

    assert_eq!(
        Template::parse("a=§b".as_bytes()).unwrap_err(),
        AttackError::Unbalanced { offset: 2 }
    );
    assert_eq!(
        Template::parse("§a§§".as_bytes()).unwrap_err(),
        AttackError::Unbalanced { offset: 5 }
    );
}

#[test]
fn bad_plans() {
    let t = || Template::parse(TEMPLATE.as_bytes()).unwrap();
    let new = |t, m, s: &[&[&str]]| Requests::new(t, m, sets(s));
    assert_eq!(
        new(t(), AttackMode::Sniper, &[&["a"], &["b"]]).unwrap_err(),
        AttackError::SetCount {
            expected: 1,
            got: 2
        }
    );
    assert_eq!(
        new(t(), AttackMode::Pitchfork, &[&["a"]]).unwrap_err(),
        AttackError::SetCount {
            expected: 2,
            got: 1
        }
    );
    assert_eq!(
        new(
            Template::parse(b"x").unwrap(),
            AttackMode::Sniper,
            &[&["a"]]
        )
        .unwrap_err(),
        AttackError::NoPositions
    );
    assert_eq!(
        new(t(), AttackMode::ClusterBomb, &[&["a"], &[]])
            .unwrap()
            .count(),
        0
    );
    assert_eq!(new(t(), AttackMode::Sniper, &[&[]]).unwrap().count(), 0);
}

#[test]
fn positions_by_offset() {
    // The § in the data is no position, whole or in half.
    let bytes = "a=§1§&b=2&c=".as_bytes();
    assert_eq!(bytes.len(), 14);
    let at = [(4, 5), (10, 11), (14, 14)];
    let t = Template::from_positions(bytes, &at).unwrap();
    assert_eq!((t.positions(), t.original(1)), (3, Some(&b"2"[..])));
    assert_eq!(t.baseline(), bytes);
    assert_eq!(t.ranges(), at);
    let requests =
        Requests::new(t, AttackMode::Pitchfork, sets(&[&["X"], &["§"], &["Z"]])).unwrap();
    let request = requests.get(0).unwrap().request;
    assert_eq!(String::from_utf8(request).unwrap(), "a=§X§&b=§&c=Z");

    // The same attack as with markers.
    let marked = Template::parse(TEMPLATE.as_bytes()).unwrap();
    let again = Template::from_positions(&marked.baseline(), &marked.ranges()).unwrap();
    assert_eq!(marked, again);

    // Touching and empty ones are fine, all of the template too.
    for ok in [
        &[(0, 1), (1, 1), (1, 14)][..],
        &[(0, 14)],
        &[(3, 3), (3, 3)],
    ] {
        assert_eq!(Template::from_positions(bytes, ok).unwrap().ranges(), ok);
    }
    for (bad, index) in [
        (&[(0, 15)][..], 0),
        (&[(15, 15)], 0),
        (&[(3, 2)], 0),
        (&[(4, 6), (5, 7)], 1),
        (&[(4, 6), (0, 1)], 1),
        (&[(0, usize::MAX)], 0),
    ] {
        match Template::from_positions(bytes, bad) {
            Err(AttackError::BadPosition { index: i, .. }) => assert_eq!(i, index),
            other => panic!("{bad:?}: {other:?}"),
        }
    }
    let none = Template::from_positions(bytes, &[]).unwrap();
    assert_eq!(
        Requests::new(none, AttackMode::Sniper, sets(&[&["x"]])).unwrap_err(),
        AttackError::NoPositions
    );
}
