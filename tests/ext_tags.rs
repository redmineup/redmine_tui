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

// ---- tags on an issue: tags.set / tags.find ----

fn found(s: &Stand, tag: &str) -> Vec<i64> {
    s.ext("readonly", "tags.find", json!({"tag": tag})).result()["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_i64().unwrap())
        .collect()
}

#[test]
fn tags_set_writes_the_plugin_params_and_is_checked_through_the_filter() {
    let s = stand();
    let r = s
        .ext(
            "operator",
            "tags.set",
            json!({"issue_id": 2, "tag_list": "backend, docs"}),
        )
        .result();
    assert_eq!(r["verified"], true, "{r}");
    assert_eq!(
        s.writes().last().unwrap().2,
        json!({"issue": {"tag_list": ["backend", "docs"]}}),
        "names are split and trimmed, nothing else is sent"
    );
    assert_eq!(found(&s, "docs"), [2]);
    for (key, val) in [("add_tag_list", "idea"), ("remove_tag_list", "docs")] {
        let r = s
            .ext("operator", "tags.set", json!({"issue_id": 2, key: val}))
            .result();
        assert_eq!(r["verified"], true, "{key}: {r}");
    }
    assert_eq!(found(&s, "idea,backend"), [2]);
    assert!(found(&s, "docs").is_empty(), "removed");
    let r = s
        .ext(
            "operator",
            "tags.set",
            json!({"issue_id": 2, "tag_list": "none"}),
        )
        .result();
    assert_eq!(r["verified"], true, "{r}");
    assert!(found(&s, "backend,idea").is_empty(), "cleared");
}

#[test]
fn tags_set_is_unknown_when_the_server_ignores_the_filter() {
    let s = Stand::new_env(
        "tags",
        concat!(env!("CARGO_MANIFEST_DIR"), "/extensions/tags/tags"),
        &[("MOCK_NO_TAGS", "1")],
    );
    let r = s
        .ext(
            "operator",
            "tags.set",
            json!({"issue_id": 2, "tag_list": "backend"}),
        )
        .result();
    assert_eq!(r["verified"], "unknown", "{r}");
}

#[test]
fn tags_set_needs_operator_and_bad_names_make_no_write() {
    let s = stand();
    for profile in ["readonly", "developer"] {
        assert_ne!(
            s.ext(profile, "tags.set", json!({"issue_id": 2, "tag_list": "a"}))
                .code,
            0,
            "{profile}"
        );
    }
    for args in [
        json!({"issue_id": 2}),
        json!({"issue_id": 2, "tag_list": "a,,b"}),
        json!({"issue_id": 2, "add_tag_list": "none"}),
        json!({"issue_id": 0, "tag_list": "a"}),
        json!({"issue_id": 2, "tag_list": 5}),
    ] {
        assert_ne!(
            s.ext("operator", "tags.set", args.clone()).code,
            0,
            "{args}"
        );
    }
    assert!(s.writes().is_empty(), "{:?}", s.writes());
}

#[test]
fn the_extension_declares_what_it_reaches_and_brings_its_own_help() {
    let s = stand();
    let l = s.run(&["ext", "list", "--format", "json"]);
    assert_eq!(l.code, 0, "{}", l.stderr);
    let rest = l.json()["data"][0]["rest"].clone();
    let rest: Vec<&str> = rest
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r.as_str().unwrap())
        .collect();
    assert!(rest.contains(&"PUT /issues/:id.json") && rest.contains(&"GET /tags.json"));
    assert!(!rest.iter().any(|r| r.contains("helpdesk")));
    let sc = s.run(&["schema", "tags.set", "--format", "json"]);
    let c = sc.json()["data"]["caveats"].to_string();
    assert!(
        c.contains("issue get") && c.contains("verified"),
        "the extension's own caveats are in the schema: {c}"
    );
}
