//! Weft sync server binary. Configuration via `WEFT_ADDR`, `WEFT_DATA_DIR`, `WEFT_STATIC_DIR`,
//! `WEFT_LIMIT_*` and `WEFT_ALLOWED_ORIGINS` (see `weft_server::Limits`);
//! log filter via `RUST_LOG` (default `info`).
//!
//! `weft-server export-notes --data-dir <dir> --user <username> --out <dir>` instead exports one
//! user's notes as Markdown (see `weft_server::export`).

use std::path::PathBuf;

use tracing_subscriber::EnvFilter;

const EXPORT_USAGE: &str =
    "usage: weft-server export-notes --data-dir <dir> --user <username> --out <empty dir>";

fn export_notes(args: &[String]) -> ! {
    let (mut data_dir, mut user, mut out) = (None, None, None);
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let slot = match flag.as_str() {
            "--data-dir" => &mut data_dir,
            "--user" => &mut user,
            "--out" => &mut out,
            "-h" | "--help" => {
                println!("{EXPORT_USAGE}");
                std::process::exit(0);
            }
            other => {
                eprintln!("weft-server export-notes: unknown argument {other:?}\n{EXPORT_USAGE}");
                std::process::exit(2);
            }
        };
        match it.next() {
            Some(v) => *slot = Some(v.clone()),
            None => {
                eprintln!("weft-server export-notes: {flag} needs a value\n{EXPORT_USAGE}");
                std::process::exit(2);
            }
        }
    }
    let (Some(data_dir), Some(user), Some(out)) = (data_dir, user, out) else {
        eprintln!("{EXPORT_USAGE}");
        std::process::exit(2);
    };
    let out = PathBuf::from(out);
    match weft_server::export::export_notes(&PathBuf::from(data_dir), &user, &out) {
        Ok(s) => {
            println!(
                "exported {} notes ({} archived) and {} images to {}",
                s.notes,
                s.archived,
                s.images,
                out.display()
            );
            std::process::exit(0);
        }
        Err(e) => {
            eprintln!("weft-server export-notes: {e}");
            std::process::exit(1);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("export-notes") {
        export_notes(&args[1..]);
    }
    serve();
}

#[tokio::main]
async fn serve() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .init();
    let config = match weft_server::Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("weft-server: {e}");
            std::process::exit(2);
        }
    };
    if let Err(e) = weft_server::run(config).await {
        tracing::error!(error = %e, "server failed");
        std::process::exit(1);
    }
}
