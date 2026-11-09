mod agent;
mod app;
mod auth;
mod cfg;
mod context;
mod rich;
mod rm;
mod select;
mod store;
mod tree;
mod ui;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--action") {
        std::process::exit(action(args.get(2).map(String::as_str).unwrap_or("open")));
    }
    if args.get(1).map(String::as_str) == Some("--store-secret") && args.len() == 4 {
        // secret on stdin, never argv
        let mut v = String::new();
        let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut v);
        return match cfg::secret_set(&args[2], &args[3], v.trim_end_matches('\n')) {
            Ok(_) => {}
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1)
            }
        };
    }
    let term = ratatui::init();
    let mut app = app::App::new(term);
    app.run();
    ratatui::restore();
}

fn action(name: &str) -> i32 {
    if name != "open" {
        eprintln!("unknown action {name}");
        return 2;
    }
    let mut a: Vec<String> = ["plugin", "pane", "open", "--plugin", cfg::PLUGIN_ID, "--entrypoint", "pane", "--placement", "split", "--direction", "right"].iter().map(|s| s.to_string()).collect();
    if let Ok(p) = std::env::var("HERDR_PANE_ID") {
        if let Ok(v) = agent::herdr(&["pane", "current", "--pane", &p]) {
            if let Some(c) = v["result"]["pane"]["cwd"].as_str() {
                a.extend(["--cwd".into(), c.into()]);
            }
        }
        a.extend(["--target-pane".into(), p]);
    }
    let refs: Vec<&str> = a.iter().map(String::as_str).collect();
    match agent::herdr(&refs) {
        Ok(_) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}
