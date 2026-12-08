//! Tags extension (extensions/tags/tags) end to end against the mock Redmine.
#![cfg(target_os = "macos")]

mod common;
use common::Stand;
use serde_json::json;

fn stand() -> Stand {
    Stand::new(
        "tags",
        concat!(env!("CARGO_MANIFEST_DIR"), "/extensions/tags/tags"),
    )
}

#[test]
fn declares_reads_and_writes_with_the_right_access() {
    let rows = stand().declared("tags");
    let get = |n: &str| {
        rows.iter()
            .find(|r| r["name"] == n)
            .unwrap_or_else(|| panic!("{n}: {rows:?}"))
            .clone()
    };
    for n in ["tags.list", "tags.get"] {
        assert_eq!(get(n)["permission"], "tags.read", "{n}");
    }
    for n in ["tags.create", "tags.rename", "tags.delete"] {
        assert_eq!(get(n)["permission"], "tags.write", "{n}");
    }
    assert_eq!(get("tags.delete")["destructive"], true);
    assert!(rows.iter().all(|r| r["name"] != "tags.merge"));
}

#[test]
fn reads_work_under_readonly() {
    let s = stand();
    let r = s
        .ext(
            "readonly",
            "tags.list",
            json!({"kind": "issue", "limit": 2}),
        )
        .result();
    assert_eq!(r["total_count"], 3);
    assert_eq!(r["tags"].as_array().unwrap().len(), 2);
    assert_eq!(r["tags"][0]["name"], "backend");
    let g = s.ext("readonly", "tags.get", json!({"id": 2})).result();
    assert_eq!(g["tag"]["name"], "front");
    let missing = s.ext("readonly", "tags.get", json!({"id": 99}));
    assert_eq!(missing.code, 14, "a missing tag is the extension's error");
    assert!(s.writes().is_empty());
}

#[test]
fn writes_are_refused_below_operator_and_dry_run_makes_no_request() {
    let s = stand();
    for profile in ["readonly", "developer"] {
        let o = s.ext(profile, "tags.create", json!({"name": "new"}));
        assert_ne!(o.code, 0, "{profile}");
    }
    let o = s.dry("tags.delete", json!({"id": 1}));
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert!(s.writes().is_empty(), "{:?}", s.writes());
}

#[test]
fn every_write_is_verified_by_a_reread() {
    let s = stand();
    let c = s
        .ext(
            "operator",
            "tags.create",
            json!({"name": " urgent ", "color": "#ff0000"}),
        )
        .result();
    assert_eq!(c["verified"], true);
    assert_eq!(c["tag"]["name"], "urgent");
    let id = c["tag"]["id"].as_i64().unwrap();
    let r = s
        .ext("operator", "tags.rename", json!({"id": id, "name": "hot"}))
        .result();
    assert_eq!(r["verified"], true);
    assert_eq!(r["tag"]["name"], "hot");
    assert_eq!(r["tag"]["color"], "#ff0000");
    let d = s.ext("operator", "tags.delete", json!({"id": id})).result();
    assert_eq!(
        (&d["deleted"], &d["verified"]),
        (&json!(true), &json!(true))
    );
    let w = s.writes();
    let seen: Vec<_> = w.iter().map(|x| (x.0.as_str(), x.1.clone())).collect();
    let path = format!("/tags/{id}.json");
    assert_eq!(
        seen,
        [
            ("POST", "/tags.json".to_string()),
            ("PUT", path.clone()),
            ("DELETE", path)
        ]
    );
    assert_eq!(
        w[0].2,
        json!({"tag": {"name": "urgent", "color": "#ff0000"}}),
        "only tag.name and tag.color"
    );
}

#[test]
fn bad_arguments_make_no_writes() {
    let s = stand();
    for (cmd, args) in [
        ("tags.create", json!({"name": "  "})),
        ("tags.create", json!({"name": "x", "color": 5})),
        ("tags.rename", json!({"id": 1})),
        ("tags.rename", json!({"id": 0, "name": "x"})),
        ("tags.delete", json!({"id": "1"})),
    ] {
        let o = s.ext("operator", cmd, args.clone());
        assert_ne!(o.code, 0, "{cmd} {args}");
    }
    assert!(s.writes().is_empty(), "{:?}", s.writes());
}
