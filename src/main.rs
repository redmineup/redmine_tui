mod agent;
mod app;
mod attachments;
mod auth;
mod batch;
mod cfg;
mod cli;
mod context;
mod ctxread;
mod delta;
mod discovery;
mod ext;
mod herdr_env;
mod memberships;
mod ops;
mod output;
mod policy;
mod reads;
mod resources;
mod rich;
mod rm;
mod select;
mod session;
mod store;
mod tree;
mod ui;
mod wiki;
mod writes;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match cli::route(&args) {
        cli::Route::Action(name) => std::process::exit(action(&name)),
        cli::Route::StoreSecret(conn, kind) => {
            // secret on stdin, never argv
            if let Err(e) = policy::check_store_secret(std::env::var("HERDR_REDMINE_PROFILE").ok().as_deref()) {
                eprintln!("{}", e.message);
                std::process::exit(e.exit_code())
            }
            let mut v = String::new();
            let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut v);
            if let Err(e) = cfg::secret_set(&conn, &kind, v.trim_end_matches('\n')) {
                eprintln!("{e}");
                std::process::exit(1)
            }
        }
        cli::Route::Run(g, req) => std::process::exit(cli::run(&g, &req)),
        cli::Route::Usage(e) => e.exit(),
        cli::Route::Tui => {
            let herdr = herdr_env::detect();
            if !herdr {
                cfg::set_standalone();
            }
            let term = ratatui::init();
            let mut app = app::App::new(term, herdr);
            app.run();
            ratatui::restore();
        }
    }
}

fn action(name: &str) -> i32 {
    if name != "open" {
        eprintln!("unknown action {name}");
        return 2;
    }
    let mut a: Vec<String> = [
        "plugin",
        "pane",
        "open",
        "--plugin",
        cfg::PLUGIN_ID,
        "--entrypoint",
        "pane",
        "--placement",
        "split",
        "--direction",
        "right",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if let Ok(p) = std::env::var("HERDR_PANE_ID") {
        if let Ok(v) = agent::herdr(&["pane", "current", "--pane", &p])
            && let Some(c) = v["result"]["pane"]["cwd"].as_str()
        {
            a.extend(["--cwd".into(), c.into()]);
        }
        a.extend(["--target-pane".into(), p]);
    }
    let refs: Vec<&str> = a.iter().map(String::as_str).collect();
    match agent::herdr(&refs) {
        Ok(_) => 0,
        Err(e) => {
            eprintln!("{}", herdr_env::open_error(&e));
            1
        }
    }
}
