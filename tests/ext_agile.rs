//! Agile extension (extensions/agile/agile) end to end against the mock Redmine.
#![cfg(target_os = "macos")]

mod common;
use common::Stand;
use serde_json::json;

const EXT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/extensions/agile/agile");

fn stand() -> Stand {
    Stand::new("agile", EXT)
}

#[test]
fn declares_reads_and_writes_with_the_right_access() {
    let rows = stand().declared("agile");
    let get = |n: &str| {
        rows.iter()
            .find(|r| r["name"] == n)
            .unwrap_or_else(|| panic!("{n}: {rows:?}"))
            .clone()
    };
    for n in [
        "agile.sprints",
        "agile.sprint",
        "agile.card",
        "agile.timeline",
    ] {
        assert_eq!(get(n)["permission"], "agile.read", "{n}");
    }
    for n in [
        "agile.sprint_create",
        "agile.sprint_update",
        "agile.sprint_delete",
        "agile.card_set",
    ] {
        assert_eq!(get(n)["permission"], "agile.write", "{n}");
    }
    assert_eq!(get("agile.sprint_delete")["destructive"], true);
}

#[test]
fn reads_work_under_readonly_and_resolve_a_project_identifier() {
    let s = stand();
    let r = s
        .ext("readonly", "agile.sprints", json!({"project": "alpha"}))
        .result();
    assert_eq!(r["total_count"], 2);
    assert_eq!(r["sprints"][0]["name"], "Sprint 1");
    let r = s
        .ext(
            "readonly",
            "agile.sprints",
            json!({"project": "1", "status": "active"}),
        )
        .result();
    assert_eq!(r["sprints"].as_array().unwrap().len(), 1);
    assert!(
        r["untrusted"]
            .as_array()
            .unwrap()
            .contains(&json!("sprints.description"))
    );
    let g = s
        .ext(
            "readonly",
            "agile.sprint",
            json!({"project": "alpha", "sprint_id": 1, "issues": true}),
        )
        .result();
    assert_eq!(g["sprint"]["issues"][0]["id"], 1);
    assert_eq!(g["sprint"]["story_points"], 7);
    let c = s
        .ext("readonly", "agile.card", json!({"issue_id": 1}))
        .result();
    assert_eq!(
        c["card"],
        json!({"issue_id": 1, "story_points": 5, "sprint_id": 1, "color": "blue", "position": 1})
    );
    assert_eq!(
        s.ext("readonly", "agile.card", json!({"issue_id": 99}))
            .code,
        14
    );
    assert!(s.writes().is_empty());
}

#[test]
fn writes_are_refused_below_operator_and_dry_run_makes_no_request() {
    let s = stand();
    for profile in ["readonly", "developer"] {
        let o = s.ext(
            profile,
            "agile.card_set",
            json!({"issue_id": 1, "story_points": 3}),
        );
        assert_ne!(o.code, 0, "{profile}");
    }
    let o = s.dry(
        "agile.sprint_delete",
        json!({"project": "1", "sprint_id": 1}),
    );
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert!(s.writes().is_empty(), "{:?}", s.writes());
}

#[test]
fn card_set_sends_only_the_agile_params_and_is_verified_by_a_reread() {
    let s = stand();
    let r = s
        .ext(
            "operator",
            "agile.card_set",
            json!({"issue_id": 3, "story_points": 8, "sprint_id": 1, "color": "red"}),
        )
        .result();
    assert_eq!(r["verified"], true, "{r}");
    assert_eq!(
        r["card"],
        json!({"issue_id": 3, "story_points": 8, "sprint_id": 1, "color": "red", "position": 3})
    );
    assert_eq!(
        s.writes().last().unwrap().2,
        json!({"issue": {"agile_data_attributes": {"story_points": 8, "agile_sprint_id": 1}, "agile_color_attributes": {"color": "red"}}})
    );
    let r = s
        .ext(
            "operator",
            "agile.card_set",
            json!({"issue_id": 3, "sprint_id": 0, "story_points": 0}),
        )
        .result();
    assert_eq!(r["verified"], true, "{r}");
    assert_eq!(r["card"]["sprint_id"], json!(null));
    assert_eq!(
        r["card"]["story_points"], 0,
        "0 points is a value, not a clear"
    );
    assert_eq!(
        s.writes().last().unwrap().2["issue"]["agile_data_attributes"],
        json!({"story_points": 0, "agile_sprint_id": ""})
    );
    let r = s
        .ext(
            "operator",
            "agile.card_set",
            json!({"issue_id": 3, "clear_story_points": true}),
        )
        .result();
    assert_eq!(r["card"]["story_points"], json!(null));
}

#[test]
fn card_set_refusals_and_bad_arguments_leave_no_wrong_write() {
    let s = stand();
    let o = s.ext(
        "operator",
        "agile.card_set",
        json!({"issue_id": 3, "sprint_id": 2}),
    );
    assert_eq!(o.code, 14, "the Server's refusal is the extension's error");
    let before = s.writes().len();
    for args in [
        json!({"issue_id": 3}),
        json!({"issue_id": 3, "story_points": -1}),
        json!({"issue_id": 3, "story_points": "x"}),
        json!({"issue_id": 3, "story_points": 1, "clear_story_points": true}),
        json!({"issue_id": 3, "color": "pink"}),
        json!({"issue_id": 3, "color": "none"}),
        json!({"issue_id": 0, "story_points": 1}),
    ] {
        let o = s.ext("operator", "agile.card_set", args.clone());
        assert_ne!(o.code, 0, "{args}");
    }
    assert_eq!(
        s.writes().len(),
        before,
        "bad arguments are refused before a request"
    );
    assert_eq!(
        s.ext(
            "operator",
            "agile.card_set",
            json!({"issue_id": 3, "color": "none"})
        )
        .ext_code(),
        json!("unsupported")
    );
}

#[test]
fn sprints_are_created_changed_and_deleted_with_a_reread() {
    let s = stand();
    let c = s
        .ext(
            "operator",
            "agile.sprint_create",
            json!({"project": "alpha", "name": " Sprint 9 ", "start_date": "2026-02-01", "end_date": "2026-02-14", "status": "open", "sharing": "tree"}),
        )
        .result();
    assert_eq!(c["verified"], true, "{c}");
    assert_eq!(c["sprint"]["name"], "Sprint 9");
    assert_eq!(c["sprint"]["sharing"], "tree");
    assert_eq!(
        s.writes()[0].2,
        json!({"agile_sprint": {"name": "Sprint 9", "status": 0, "sharing": 3, "start_date": "2026-02-01", "end_date": "2026-02-14"}}),
        "names are sent as the plugin's numbers"
    );
    let id = c["sprint"]["id"].as_i64().unwrap();
    let u = s
        .ext(
            "operator",
            "agile.sprint_update",
            json!({"project": "1", "sprint_id": id, "status": "active"}),
        )
        .result();
    assert_eq!(u["verified"], true, "{u}");
    assert_eq!(u["sprint"]["status"], "active");
    let d = s
        .ext(
            "operator",
            "agile.sprint_delete",
            json!({"project": "1", "sprint_id": id}),
        )
        .result();
    assert_eq!(
        (&d["deleted"], &d["verified"]),
        (&json!(true), &json!(true))
    );
    let busy = s.ext(
        "operator",
        "agile.sprint_delete",
        json!({"project": "1", "sprint_id": 1}),
    );
    assert_eq!(
        busy.code, 14,
        "a sprint with issues is the Server's refusal"
    );
    for args in [
        json!({"project": "1", "name": "x"}),
        json!({"project": "1", "name": "x", "start_date": "2026/01/01", "end_date": "2026-01-02"}),
        json!({"project": "1", "name": "x", "start_date": "2026-01-01", "end_date": "2026-01-02", "status": "paused"}),
    ] {
        assert_ne!(
            s.ext("operator", "agile.sprint_create", args.clone()).code,
            0,
            "{args}"
        );
    }
}

#[test]
fn timeline_takes_issues_or_a_sprint_and_marks_names_untrusted() {
    let s = stand();
    let r = s
        .ext(
            "readonly",
            "agile.timeline",
            json!({"issues": "1, 2", "from": "2026-01-01"}),
        )
        .result();
    assert_eq!(r["timeline"]["total"], 2);
    assert_eq!(r["timeline"]["issues"][0]["events"][0]["journal_id"], 401);
    assert!(
        r["untrusted"]
            .as_array()
            .unwrap()
            .contains(&json!("timeline.refs.statuses.name"))
    );
    let d = s
        .ext(
            "readonly",
            "agile.timeline",
            json!({"sprint": 1, "durations": true}),
        )
        .result();
    assert_eq!(d["timeline"]["mode"], "durations");
    assert_eq!(d["timeline"]["issues"][0]["span"][2], 345600);
    let gets = s.gets();
    let raw = &gets
        .iter()
        .rev()
        .find(|g| g.0 == "/agile/issues_timeline.json")
        .unwrap()
        .1;
    assert!(
        raw.contains("include%5B%5D=span") || raw.contains("include[]=span"),
        "{raw}"
    );
    assert!(raw.contains("mode=durations"), "{raw}");
    for args in [
        json!({}),
        json!({"issues": "a"}),
        json!({"issues": "1", "include": "bogus"}),
        json!({"issues": "1", "from": "yesterday"}),
    ] {
        assert_ne!(
            s.ext("readonly", "agile.timeline", args.clone()).code,
            0,
            "{args}"
        );
    }
}

#[test]
fn a_server_without_the_plugin_is_the_servers_refusal() {
    let s = Stand::new_env("agile", EXT, &[("MOCK_NO_AGILE", "1")]);
    let o = s.ext("readonly", "agile.card", json!({"issue_id": 1}));
    assert_eq!(o.code, 14);
    assert_eq!(o.ext_code(), json!("not_found"));
}

#[test]
fn caveats_say_what_an_agent_must_know() {
    let s = stand();
    for (cmd, word) in [
        ("agile.card", "issue get"),
        ("agile.card_set", "cleared"),
        ("agile.sprint_delete", "agile.card_set"),
        ("agile.timeline", "Untrusted"),
    ] {
        let sc = s.run(&["schema", cmd, "--format", "json"]);
        let c = sc.json()["data"]["caveats"].to_string();
        assert!(c.contains(word), "{cmd}: {c}");
    }
}

#[test]
fn count_only_sends_no_include_and_a_cleared_text_is_still_verified() {
    let s = stand();
    let r = s
        .ext(
            "readonly",
            "agile.timeline",
            json!({"issues": "1", "count_only": true}),
        )
        .result();
    assert_eq!(r["timeline"]["total"], 1);
    let raw = s
        .gets()
        .into_iter()
        .rev()
        .find(|g| g.0 == "/agile/issues_timeline.json")
        .unwrap()
        .1;
    assert!(!raw.contains("include"), "{raw}");
    assert_ne!(
        s.ext(
            "readonly",
            "agile.timeline",
            json!({"issues": "1", "count_only": true, "include": "events"})
        )
        .code,
        0
    );
    let u = s
        .ext(
            "operator",
            "agile.sprint_update",
            json!({"project": "1", "sprint_id": 1, "description": ""}),
        )
        .result();
    assert_eq!(u["verified"], true, "{u}");
}

#[test]
fn closing_a_sprint_with_open_issues_is_the_servers_refusal() {
    let s = stand();
    let o = s.ext(
        "operator",
        "agile.sprint_update",
        json!({"project": "1", "sprint_id": 1, "status": "closed"}),
    );
    assert_eq!(o.code, 14, "{}", o.stderr);
}

#[test]
fn declares_screens_and_a_scope_with_their_moves() {
    let s = stand();
    let o = s.run(&["ext", "list", "--format", "json"]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let l = o.json()["data"].clone();
    let e = &l.as_array().unwrap()[0];
    let names: Vec<_> = e["screens"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["board", "burndown", "burnup", "cumulative_flow", "velocity"]
    );
    assert_eq!(e["scopes"][0]["filter"], "agile_sprints");
}

#[test]
fn the_sprint_scope_lists_choices_and_marks_labels_untrusted() {
    let r = stand()
        .ext("readonly", "agile.sprint_scope", json!({"project": "1"}))
        .result();
    assert_eq!(r["choices"][0]["value"], "1");
    assert_eq!(r["choices"][0]["label"], "Sprint 1");
    assert!(
        r["choices"][0]["hint"]
            .as_str()
            .unwrap()
            .starts_with("active")
    );
    assert_eq!(r["choices"][1]["value"], "2");
}

#[test]
fn the_board_shows_only_the_statuses_its_cards_have_or_may_move_to() {
    let st = stand();
    let r = st
        .ext(
            "readonly",
            "agile.board",
            json!({"project": "1", "scope": "1"}),
        )
        .result();
    let cols = r["columns"].as_array().unwrap();
    let titles: Vec<_> = cols.iter().map(|c| c["title"].as_str().unwrap()).collect();
    assert_eq!(
        titles,
        ["New", "In Progress", "Resolved"],
        "no card is or can be Closed"
    );
    let new = &cols[0];
    assert_eq!(new["collapsed"], false);
    assert_eq!(new["value"], "1");
    let item = &new["items"][0];
    assert_eq!(item["id"], 1);
    assert_eq!(item["badge"], "5sp");
    assert_eq!(item["color"], "blue");
    assert!(item["kind"].is_string() && item["targets"].is_array());
    assert!(r["subtitle"].as_str().unwrap().contains("0/1 done"));
    assert!(
        r["untrusted"]
            .as_array()
            .unwrap()
            .contains(&json!("columns.items.title"))
    );
}

#[test]
fn charts_are_computed_from_the_history_and_say_so() {
    let s = stand();
    let args = json!({"project": "1", "scope": "1"});
    let bd = s.ext("readonly", "agile.burndown", args.clone()).result();
    let x = bd["x"].as_array().unwrap();
    assert_eq!(x[0], "01-05");
    let rem = bd["series"][0]["values"].as_array().unwrap();
    assert_eq!(rem[0], 5);
    // issue 901 enters the sprint on 01-08 with 3 points: scope grows
    let up = s.ext("readonly", "agile.burnup", args.clone()).result();
    let scope = up["series"][1]["values"].as_array().unwrap();
    assert_eq!((scope[0].clone(), scope[3].clone()), (json!(5), json!(8)));
    let done = up["series"][0]["values"].as_array().unwrap();
    assert_eq!(done[7], 5, "issue 1 closes on 01-12: {done:?}");
    assert!(
        bd["note"]
            .as_str()
            .unwrap()
            .contains("differ from the plugin")
    );
    let cf = s.ext("readonly", "agile.cumulative_flow", args).result();
    assert_eq!(cf["series"][0]["style"], "area");
    let v = s
        .ext(
            "readonly",
            "agile.velocity",
            json!({"project": "1", "scope": "1"}),
        )
        .result();
    assert_eq!(v["x"].as_array().unwrap().len(), 14, "one point per day");
    let (added, burned) = (&v["series"][0]["values"], &v["series"][1]["values"]);
    assert_eq!(v["series"][0]["name"], "Added");
    assert_eq!(added[3].as_f64(), Some(3.0), "901 enters on 01-08");
    assert_eq!(burned[7].as_f64(), Some(5.0), "issue 1 closes on 01-12");
    assert_eq!(burned[10].as_f64(), Some(3.0), "901 closes on 01-15");
    assert_eq!(v["series"].as_array().unwrap().len(), 2, "nothing reverted");
}

#[test]
fn moves_are_writes_that_report_verified_and_the_server_refusal() {
    let s = stand();
    assert_eq!(
        s.ext(
            "readonly",
            "agile.move_status",
            json!({"id": 1, "value": "2"})
        )
        .code,
        4
    );
    let m = s
        .ext(
            "developer",
            "agile.move_status",
            json!({"id": 1, "value": "2"}),
        )
        .result();
    assert_eq!(m["verified"], true, "{m}");
    let m = s
        .ext(
            "developer",
            "agile.move_sprint",
            json!({"id": 3, "value": "1"}),
        )
        .result();
    assert_eq!(m["verified"], true, "{m}");
    let o = s.ext(
        "developer",
        "agile.move_sprint",
        json!({"id": 3, "value": "2"}),
    );
    assert_eq!(o.code, 14, "{}", o.stderr);
}

/// The order of a column is the Agile position: a move with `order` renumbers it, as the plugin's board does.
#[test]
fn a_move_with_an_order_saves_the_positions() {
    let s = stand();
    let in_sprint = s.ext(
        "developer",
        "agile.move_sprint",
        json!({"id": 2, "value": "1"}),
    );
    assert_eq!(in_sprint.result()["verified"], true);
    let in_progress = || -> Vec<i64> {
        let r = s
            .ext(
                "readonly",
                "agile.board",
                json!({"project": "1", "scope": "1"}),
            )
            .result();
        let cols = r["columns"].as_array().unwrap();
        let col = cols.iter().find(|c| c["title"] == "In Progress").unwrap();
        let items = col["items"].as_array().unwrap();
        items.iter().map(|i| i["id"].as_i64().unwrap()).collect()
    };
    let place = |order: &str| {
        s.ext(
            "developer",
            "agile.move_status",
            json!({"id": 1, "value": "2", "order": order}),
        )
    };
    // From another column: the status changes and the card lands where it was put.
    let m = place("1,2").result();
    assert_eq!(m["verified"], true, "{m}");
    assert_eq!(in_progress(), [1, 2]);
    // Within the column: only the order changes.
    let m = place("2,1").result();
    assert_eq!(m["position"], 1, "{m}");
    assert_eq!(in_progress(), [2, 1]);
    assert_ne!(place("2").code, 0, "the moved card must be in its order");
}
