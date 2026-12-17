//! The example extension (extensions/example/acme): one command and one Screen with no Scope.
#![cfg(target_os = "macos")]

mod common;
use common::Stand;
use serde_json::json;

const EXT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/extensions/example/acme");

#[test]
fn the_example_declares_a_screen_without_a_scope_and_serves_a_chart() {
    let s = Stand::new("acme", EXT);
    let o = s.run(&["ext", "list", "--format", "json"]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let l = o.json()["data"].clone();
    let e = &l.as_array().unwrap()[0];
    assert_eq!(e["screens"][0]["name"], "trend");
    assert_eq!(e["scopes"].as_array().unwrap().len(), 0);
    let r = s
        .ext("readonly", "acme.trend", json!({"project": "1"}))
        .result();
    assert_eq!(r["series"][0]["values"], json!([2, 5, 3, 8]));
    assert_eq!(
        s.ext("readonly", "acme.hello", json!({"who": "you"}))
            .result()["greeting"],
        "Hello, you!"
    );
}
