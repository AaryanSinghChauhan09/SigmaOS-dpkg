//! sigmaos-dpkg — SigmaOS dpkg-compatible package tool.
//!
//! Commands:
//!   install <file.deb>...   Install local .deb packages into the status DB
//!   install --force <file.deb>...   Skip dependency verification
//!   remove <pkg>...         Remove packages (refuses on reverse deps)
//!   purge <pkg>...          Remove all package state
//!   list                    List installed packages
//!   info <pkg>              Show status record for a package
//!   inspect <file.deb>      Dump a .deb control stanza
//!   status-file             Print the status database path
//!
//! Status DB: `$SIGMAOS_DPKG_STATUS`, else `$XDG_STATE_HOME/sigmaos/status`,
//! else `~/.local/state/sigmaos/status`.

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use sigmaos_dpkg::{read_control, DebArchive, StatusDb};

fn status_path() -> PathBuf {
    if let Ok(p) = env::var("SIGMAOS_DPKG_STATUS") {
        return PathBuf::from(p);
    }
    let base = env::var("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|_| env::var("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_else(|_| PathBuf::from("/tmp"));
    base.join("sigmaos/status")
}

fn usage() -> ! {
    eprintln!(
        "usage: sigmaos-dpkg <command>\n\
         commands:\n\
         \x20 install [--force] <file.deb>...\n\
         \x20 remove|purge <pkg>...\n\
         \x20 list\n\
         \x20 info <pkg>\n\
         \x20 inspect <file.deb>\n\
         \x20 status-file"
    );
    std::process::exit(2);
}

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-dpkg: {msg}");
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    let mut args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        usage();
    }
    let cmd = args.remove(0);
    let mut force = false;
    if cmd == "install" && args.first().map(String::as_str) == Some("--force") {
        force = true;
        args.remove(0);
    }
    if args.is_empty() && cmd != "list" && cmd != "status-file" {
        usage();
    }

    let path = status_path();

    match cmd.as_str() {
        "install" => {
            let mut db = match StatusDb::load_status_file(&path) {
                Ok(d) => d,
                Err(e) => return fail(format!("cannot load {}: {e}", path.display())),
            };
            for deb in &args {
                let bytes = match std::fs::read(deb) {
                    Ok(b) => b,
                    Err(e) => return fail(format!("cannot read {deb}: {e}")),
                };
                let control = match read_control(&bytes) {
                    Ok(c) => c,
                    Err(e) => return fail(format!("{deb}: {e}")),
                };
                let name = control.package().unwrap_or("?").to_string();
                let result = if force {
                    db.force_install(&control)
                } else {
                    db.install(&control)
                };
                match result {
                    Ok(()) => println!("installed {name} from {deb}"),
                    Err(e) => return fail(format!("{deb}: {e}")),
                }
            }
            if let Err(e) = db.save_status_file(&path) {
                return fail(format!("cannot save {}: {e}", path.display()));
            }
        }
        "remove" | "purge" => {
            let mut db = match StatusDb::load_status_file(&path) {
                Ok(d) => d,
                Err(e) => return fail(format!("cannot load {}: {e}", path.display())),
            };
            for pkg in &args {
                let result = if cmd == "purge" {
                    db.purge(pkg)
                } else {
                    db.remove(pkg).map(|_| ())
                };
                match result {
                    Ok(()) => println!("{cmd} {pkg}"),
                    Err(e) => return fail(format!("{pkg}: {e}")),
                }
            }
            if let Err(e) = db.save_status_file(&path) {
                return fail(format!("cannot save {}: {e}", path.display()));
            }
        }
        "list" => {
            let db = match StatusDb::load_status_file(&path) {
                Ok(d) => d,
                Err(e) => return fail(format!("cannot load {}: {e}", path.display())),
            };
            for name in db.package_names() {
                println!("{name}");
            }
        }
        "info" => {
            if args.len() != 1 {
                usage();
            }
            let db = match StatusDb::load_status_file(&path) {
                Ok(d) => d,
                Err(e) => return fail(format!("cannot load {}: {e}", path.display())),
            };
            match db.get(&args[0]) {
                Some(p) => print!("{}", p.to_stanza()),
                None => return fail(format!("package not installed: {}", args[0])),
            }
        }
        "inspect" => {
            if args.len() != 1 {
                usage();
            }
            let bytes = match std::fs::read(&args[0]) {
                Ok(b) => b,
                Err(e) => return fail(format!("cannot read {}: {e}", args[0])),
            };
            match DebArchive::parse(&bytes).and_then(|a| a.control()) {
                Ok(c) => {
                    for (k, v) in &c.fields {
                        println!("{k}: {v}");
                    }
                }
                Err(e) => return fail(format!("{}: {e}", args[0])),
            }
        }
        "status-file" => println!("{}", path.display()),
        _ => usage(),
    }
    ExitCode::SUCCESS
}
