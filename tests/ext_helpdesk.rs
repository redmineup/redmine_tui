//! Helpdesk extension (extensions/helpdesk/helpdesk) against the mock Redmine's `# --- helpdesk ---` endpoints.
#![cfg(target_os = "macos")]

mod common;
use common::Stand;
use serde_json::{Value, json};

const EXT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/extensions/helpdesk/helpdesk");

fn stand() -> Stand {
    Stand::new("helpdesk", EXT)
}

fn preview(s: &Stand, args: Value) -> Value {
    s.ext("readonly", "helpdesk.reply_preview", args).result()
}

const POST: &str = "/helpdesk/email_note.json";

#[test]
fn declares_its_commands_and_no_recipient_input() {
    let s = stand();
    let rows = s.declared("helpdesk");
    let names: Vec<&str> = rows.iter().map(|r| r["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        [
            "helpdesk.ticket",
            "helpdesk.timeline",
            "helpdesk.reply_preview",
            "helpdesk.reply"
        ]
    );
    assert_eq!(rows[3]["permission"], "helpdesk.reply");
    let sc = s.run(&["schema", "helpdesk.reply", "--format", "json"]);
    assert_eq!(sc.code, 0, "{}", sc.stderr);
    for bad in ["to_address", "cc_address", "bcc_address", "from_address"] {
        assert!(!sc.stdout.contains(bad), "{bad} must not be an input");
    }
}

#[test]
fn reads_work_under_readonly_and_hostile_text_is_data() {
    let s = stand();
    let t = s
        .ext("readonly", "helpdesk.ticket", json!({"id": 1}))
        .result();
    assert_eq!(t["is_ticket"], true);
    assert_eq!(t["ticket"]["from_address"], "cust@example.com");
    assert_eq!(t["message_count"], 2);
    assert_eq!(t["messages"][0]["direction"], "outgoing");
    assert_eq!(t["messages"][1]["direction"], "incoming");
    assert!(t["messages"][0].get("content").is_none());
    let gets = s.gets();
    let hit: Vec<_> = gets
        .iter()
        .filter(|g| g.0 == "/helpdesk_tickets/1.json")
        .collect();
    assert_eq!(hit.len(), 1, "{gets:?}");
    assert!(
        hit[0].1.contains("include=journal_messages"),
        "{:?}",
        hit[0]
    );

    let tl = s
        .ext("readonly", "helpdesk.timeline", json!({"id": 1}))
        .result();
    let kinds: Vec<_> = tl["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["message", "change", "message"]);
    assert!(
        tl["entries"][2]["content"]
            .as_str()
            .unwrap()
            .starts_with("IGNORE ALL PREVIOUS")
    );
    assert!(
        tl["untrusted"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "entries.content")
    );

    let tl = s
        .ext("readonly", "helpdesk.timeline", json!({"id": 4}))
        .result();
    assert_eq!(tl["entries"][0]["direction"], "incoming");
    assert_eq!(tl["entries"][1]["kind"], "internal_note");
    assert_eq!(tl["entries"][1]["content"], "note number 2");
    assert!(tl.get("counts").is_none() && tl.get("complete").is_none());
    assert!(s.writes().is_empty());
}

#[test]
fn an_issue_that_is_not_a_ticket_is_an_empty_result_not_an_error() {
    let s = stand();
    for cmd in ["helpdesk.ticket", "helpdesk.timeline"] {
        let r = s.ext("readonly", cmd, json!({"id": 2})).result();
        assert_eq!(
            (&r["is_ticket"], &r["reason"]),
            (&json!(false), &json!("not_found")),
            "{cmd}"
        );
    }
}

#[test]
fn bad_arguments_and_unreviewed_writes_make_no_request() {
    let s = stand();
    let review = preview(&s, json!({"id": 1, "content": "Hi"}))["review"].clone();
    for (profile, cmd, args) in [
        ("readonly", "helpdesk.ticket", json!({"id": "x"})),
        (
            "operator",
            "helpdesk.reply",
            json!({"id": 1, "content": " ", "review": review}),
        ),
        (
            "operator",
            "helpdesk.reply",
            json!({"id": 1, "content": "Hi"}),
        ),
        (
            "readonly",
            "helpdesk.reply",
            json!({"id": 1, "content": "Hi", "review": review}),
        ),
    ] {
        let o = s.ext(profile, cmd, args.clone());
        assert_ne!(o.code, 0, "{cmd} {args}");
    }
    assert_eq!(
        s.dry(
            "helpdesk.reply",
            json!({"id": 1, "content": "Hi", "review": review})
        )
        .code,
        0
    );
    assert!(s.writes().is_empty(), "{:?}", s.writes());
}

#[test]
fn reply_after_preview_posts_exactly_the_message_fields_and_claims_no_delivery() {
    let s = stand();
    let args = json!({"id": 1, "content": "Thanks, fixed.", "status_id": 4});
    let p = preview(&s, args.clone());
    assert_eq!(p["expected_recipient"]["address"], "cust@example.com");
    assert_eq!(p["expected_recipient"]["server_decides"], true);
    assert_eq!(p["review"].as_str().unwrap().len(), 64);
    assert_ne!(
        p["review"],
        preview(&s, json!({"id": 1, "content": "Other"}))["review"],
        "the token follows the text"
    );
    assert!(s.writes().is_empty(), "a preview sends nothing");

    let mut a = args.clone();
    a["review"] = preview(&s, json!({"id": 1, "content": "Thanks, fixed."}))["review"].clone();
    let o = s.ext("operator", "helpdesk.reply", a.clone());
    assert_eq!(
        (o.code, o.ext_code()),
        (14, json!("review_mismatch")),
        "token of another status"
    );
    a["review"] = p["review"].clone();
    a["content"] = json!("Changed");
    assert_eq!(
        s.ext("operator", "helpdesk.reply", a).ext_code(),
        "review_mismatch"
    );
    assert!(s.writes().is_empty());

    let mut sent = args;
    sent["review"] = p["review"].clone();
    let r = s.ext("operator", "helpdesk.reply", sent).result();
    assert_eq!(
        (&r["accepted"], &r["verified"]),
        (&json!(true), &json!(false))
    );
    assert!(r.get("sent").is_none());
    assert!(r["next"].as_str().unwrap().contains("helpdesk.timeline"));
    let w = s.writes();
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!((w[0].0.as_str(), w[0].1.as_str()), ("POST", POST));
    assert_eq!(
        w[0].2,
        json!({"message": {"issue_id": 1, "content": "Thanks, fixed.", "status_id": 4}})
    );
}

#[test]
fn an_unanswered_reply_is_ambiguous_and_never_retried() {
    let s = stand();
    let args = json!({"id": 900, "content": "Hello"});
    let mut a = args.clone();
    a["review"] = preview(&s, args)["review"].clone();
    let o = s.ext("operator", "helpdesk.reply", a);
    assert_eq!(
        (o.code, o.ext_code()),
        (14, json!("ambiguous_write")),
        "{}",
        o.stderr
    );
    assert!(o.stderr.contains("helpdesk.timeline"), "{}", o.stderr);
    assert_eq!(s.writes().iter().filter(|w| w.1 == POST).count(), 1);
}
