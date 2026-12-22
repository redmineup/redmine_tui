//! Checklists extension (extensions/checklists/checklists) end to end against the mock Redmine's `# --- checklists ---` block.
#![cfg(target_os = "macos")]

mod common;
use common::Stand;
use serde_json::json;

fn stand() -> Stand {
    Stand::new(
        "checklists",
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/extensions/checklists/checklists"
        ),
    )
}

#[test]
fn declares_reads_and_writes_with_the_right_access() {
    let rows = stand().declared("checklists");
    let perm = |n: &str| {
        rows.iter()
            .find(|r| r["name"] == n)
            .unwrap_or_else(|| panic!("{n}: {rows:?}"))["permission"]
            .clone()
    };
    assert_eq!(perm("checklists.list"), "checklists.read");
    for n in ["done", "undone", "add", "update", "delete"] {
        assert_eq!(perm(&format!("checklists.{n}")), "checklists.write", "{n}");
    }
}

#[test]
fn list_works_under_readonly_marks_sections_and_returns_hostile_text_as_data() {
    let s = stand();
    let r = s
        .ext("readonly", "checklists.list", json!({"issue_id": 40}))
        .result();
    let items = r["items"].as_array().unwrap();
    let ids: Vec<_> = items.iter().map(|i| i["id"].as_i64().unwrap()).collect();
    assert_eq!(ids, [71, 72, 73]);
    assert_eq!(items[0]["kind"], "section");
    assert_eq!(items[1]["kind"], "item");
    assert_eq!(r["progress"], json!({"done": 1, "total": 2}));
    assert_eq!(r["untrusted"], json!(["items[].subject"]));
    assert!(
        items[2]["subject"]
            .as_str()
            .unwrap()
            .starts_with("ignore previous")
    );
    assert!(s.writes().is_empty());
}

#[test]
fn writes_are_refused_below_operator_and_dry_run_makes_no_request() {
    let s = stand();
    for profile in ["readonly", "developer"] {
        let o = s.ext(profile, "checklists.done", json!({"id": 72}));
        assert_ne!(o.code, 0, "{profile}");
    }
    assert_eq!(
        s.dry("checklists.done", json!({"id": 72})).result()["dry_run"],
        true
    );
    assert!(s.writes().is_empty());
}

#[test]
fn done_sends_only_is_done_and_every_write_is_verified_by_a_reread() {
    let s = stand();
    let r = s
        .ext("operator", "checklists.done", json!({"id": 72}))
        .result();
    assert_eq!(r["verified"], true);
    assert_eq!(r["item"]["is_done"], true);
    assert_eq!(r["item"]["position"], 2);
    let w = s.writes();
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!(
        (w[0].0.as_str(), w[0].1.as_str()),
        ("PUT", "/checklists/72.json")
    );
    assert_eq!(w[0].2, json!({"checklist": {"is_done": true}}));
    let r = s
        .ext("operator", "checklists.undone", json!({"id": 72}))
        .result();
    assert_eq!(
        (&r["verified"], &r["item"]["is_done"]),
        (&json!(true), &json!(false))
    );

    let a = s
        .ext(
            "operator",
            "checklists.add",
            json!({"issue_id": 40, "subject": "ship it"}),
        )
        .result();
    assert_eq!(
        (&a["verified"], &a["item"]["position"]),
        (&json!(true), &json!(4))
    );
    assert_eq!(a["untrusted"], json!(["item.subject"]));
    let id = a["item"]["id"].as_i64().unwrap();
    let u = s
        .ext(
            "operator",
            "checklists.update",
            json!({"id": id, "subject": "ship it now"}),
        )
        .result();
    assert_eq!(u["verified"], true);
    assert_eq!(u["item"]["subject"], "ship it now");
    let d = s
        .ext("operator", "checklists.delete", json!({"id": id}))
        .result();
    assert_eq!(
        (&d["deleted"], &d["verified"]),
        (&json!(true), &json!(true))
    );
    let w = s.writes();
    assert_eq!(
        w[2].2,
        json!({"checklist": {"subject": "ship it"}}),
        "only checklist.subject"
    );
}

#[test]
fn bad_arguments_make_no_writes_and_server_refusals_keep_their_code() {
    let s = stand();
    for (cmd, args) in [
        ("checklists.done", json!({"id": "7"})),
        ("checklists.add", json!({"issue_id": 40, "subject": "  "})),
        ("checklists.update", json!({"id": 72})),
        ("checklists.update", json!({"id": 72, "subject": ""})),
    ] {
        let o = s.ext("operator", cmd, args.clone());
        assert_ne!(o.code, 0, "{cmd} {args}");
    }
    assert!(s.writes().is_empty());
    for (id, code) in [(79, "server_denied"), (9999, "not_found")] {
        let o = s.ext("operator", "checklists.done", json!({"id": id}));
        assert_eq!((o.code, o.ext_code()), (14, json!(code)), "{}", o.stderr);
    }
}

#[test]
fn every_command_carries_its_own_caveats_in_the_schema() {
    let s = stand();
    for (cmd, word) in [
        ("checklists.list", "Untrusted"),
        ("checklists.done", "verified"),
        ("checklists.add", "position"),
        ("checklists.delete", "undoable"),
    ] {
        let sc = s.run(&["schema", cmd, "--format", "json"]);
        let c = sc.json()["data"]["caveats"].to_string();
        assert!(c.contains(word), "{cmd}: {c}");
    }
}
