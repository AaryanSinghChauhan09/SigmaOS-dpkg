//! sigmaos-dpkg — SigmaOS dpkg-compatible package tool.
//!
//! Commands:
//!   install [--force] [--force-conf<keep|new|old|miss>] [--root DIR] <file.deb>...
//!   remove|purge [--root DIR] <pkg>...
//!   list
//!   info <pkg>
//!   files <pkg>           List payload files (dpkg -L)
//!   md5sums <pkg>         Show recorded checksums
//!   conffiles <pkg>       List configuration files
//!   divert <args>         Manage path diversions (add/remove/list/truename)
//!   verify <pkg>          Verify payload checksums (dpkg -V)
//!   inspect <file.deb>    Dump a .deb control stanza
//!   status-file           Print the status database path
//!
//! Status DB: `$SIGMAOS_DPKG_STATUS`, else `$XDG_STATE_HOME/sigmaos/status`,
//! else `~/.local/state/sigmaos/status`. `--root` unpacks payload files
//! beneath DIR and deletes them on remove/purge (default: status-only
//! operation). With `--root`, maintainer scripts (preinst/postinst/
//! prerm/postrm) are also executed with dpkg phase arguments. Installing
//! an already-present package performs an upgrade with dpkg-style
//! conffile handling: locally modified conffiles are kept.

#![forbid(unsafe_code)]
#![deny(clippy::all)]

use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use sigmaos_dpkg::{
    read_control, AltMode, Alternatives, ConffilePolicy, DebArchive, Diversions, StatusDb,
};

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
         \x20 install [--force] [--force-conf<keep|new|old|miss>] [--root DIR] <file.deb>...\n\
         \x20 remove|purge [--root DIR] <pkg>...\n\
         \x20 list\n\
         \x20 info <pkg>\n\
         \x20 files <pkg>\n\
         \x20 md5sums <pkg>\n\
         \x20 conffiles <pkg>\n\
         \x20 divert add|remove|list|truename ...\n\
         \x20 triggers\n\
         \x20 alternatives install|remove|auto|manual|select|display|list ...\n\
         \x20 verify <pkg>\n\
         \x20 inspect <file.deb>\n\
         \x20 status-file"
    );
    std::process::exit(2);
}

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-dpkg: {msg}");
    ExitCode::FAILURE
}

/// Diversions file mirroring the status file's location:
/// `<status-parent>/diversions` (for `/var/lib/dpkg/status` this yields
/// the real `/var/lib/dpkg/diversions`).
fn diversions_path(status_path: &Path) -> PathBuf {
    status_path
        .parent()
        .map(|p| p.join("diversions"))
        .unwrap_or_else(|| PathBuf::from("diversions"))
}

/// `<status-parent>/triggers`, mirroring `/var/lib/dpkg/triggers`.
fn triggers_dir(status_path: &Path) -> PathBuf {
    status_path
        .parent()
        .map(|p| p.join("triggers"))
        .unwrap_or_else(|| PathBuf::from("triggers"))
}

/// `<status-parent>/alternatives`, mirroring `/var/lib/dpkg/alternatives`.
fn alternatives_dir(status_path: &Path) -> PathBuf {
    status_path
        .parent()
        .map(|p| p.join("alternatives"))
        .unwrap_or_else(|| PathBuf::from("alternatives"))
}

/// Info-file directory mirroring the status file's location:
/// `<status-dir>/info` (for `/var/lib/dpkg/status` this yields the real
/// `/var/lib/dpkg/info`).
fn info_dir(status_path: &Path) -> PathBuf {
    status_path
        .parent()
        .map(|p| p.join("info"))
        .unwrap_or_else(|| PathBuf::from("info"))
}

fn load_db(path: &Path) -> Result<StatusDb, String> {
    let mut db = StatusDb::load_status_file(path)
        .map_err(|e| format!("cannot load {}: {e}", path.display()))?;
    db.load_info_files(&info_dir(path))
        .map_err(|e| format!("cannot load info files: {e}"))?;
    Ok(db)
}

fn save_db(db: &StatusDb, path: &Path) -> Result<(), String> {
    db.save_status_file(path)
        .map_err(|e| format!("cannot save {}: {e}", path.display()))?;
    db.save_info_files(&info_dir(path))
        .map_err(|e| format!("cannot save info files: {e}"))
}

/// Conffile paths in `Conffiles` are absolute (`/etc/...`) while payload
/// paths are root-relative (`etc/...`); normalize for comparisons and
/// for joining beneath `--root` (an unstripped absolute path would
/// escape the root entirely).
fn payload_path(p: &str) -> &str {
    p.trim_start_matches('/')
}

/// Maintainer scripts shipped in `control.tar` and persisted as
/// `<pkg>.<name>` info files, mirroring `/var/lib/dpkg/info/`.
const SCRIPT_NAMES: [&str; 4] = ["preinst", "postinst", "prerm", "postrm"];

/// Run a maintainer script via `sh` with dpkg-style phase arguments.
/// `cwd` is the install root (scripts operate relative to it).
fn run_script(path: &Path, args: &[&str], cwd: &Path) -> Result<(), String> {
    let status = std::process::Command::new("sh")
        .arg(path)
        .args(args)
        .current_dir(cwd)
        .status()
        .map_err(|e| format!("cannot run {}: {e}", path.display()))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{} exited with {status}", path.display()))
    }
}

/// Write maintainer scripts extracted from `control.tar` into the info
/// dir as `<pkg>.<script>`; scripts no longer shipped are removed.
fn save_maintainer_scripts(
    info_dir: &Path,
    pkg: &str,
    scripts: &std::collections::BTreeMap<String, (Vec<u8>, u32)>,
) -> Result<(), String> {
    for name in SCRIPT_NAMES {
        let dest = info_dir.join(format!("{pkg}.{name}"));
        match scripts.get(name) {
            Some((data, _mode)) => {
                std::fs::write(&dest, data)
                    .map_err(|e| format!("cannot write {}: {e}", dest.display()))?;
            }
            None => match std::fs::remove_file(&dest) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("cannot remove {}: {e}", dest.display())),
            },
        }
    }
    Ok(())
}

/// Delete `<pkg>.<script>` info files (missing files are OK).
fn remove_maintainer_scripts(info_dir: &Path, pkg: &str) -> std::io::Result<()> {
    for name in SCRIPT_NAMES {
        let p = info_dir.join(format!("{pkg}.{name}"));
        match std::fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Run `<info_dir>/<pkg>.<script> <phase-args>` if the script exists.
fn maybe_run_script(
    info_dir: &Path,
    pkg: &str,
    script: &str,
    args: &[&str],
    cwd: &Path,
) -> Result<(), String> {
    let path = info_dir.join(format!("{pkg}.{script}"));
    if path.exists() {
        run_script(&path, args, cwd)?;
    }
    Ok(())
}

/// Write one payload file beneath `root`, refusing traversal paths.
fn unpack_file(root: &Path, path: &str, data: &[u8], mode: u32) -> Result<(), String> {
    if path.is_empty()
        || path.starts_with('/')
        || path
            .split('/')
            .any(|c| c.is_empty() || c == "." || c == "..")
    {
        return Err(format!("unsafe payload path: {path}"));
    }
    let full = root.join(path);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    std::fs::write(&full, data).map_err(|e| format!("cannot write {}: {e}", full.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&full, std::fs::Permissions::from_mode(mode & 0o7777))
            .map_err(|e| format!("cannot chmod {}: {e}", full.display()))?;
    }
    Ok(())
}

fn main() -> ExitCode {
    let mut args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        usage();
    }
    let cmd = args.remove(0);
    let mut force = false;
    let mut conf_policy = ConffilePolicy::Keep;
    let mut root: Option<PathBuf> = None;
    if cmd == "install" || cmd == "remove" || cmd == "purge" || cmd == "alternatives" {
        while let Some(flag) = args.first().map(String::as_str) {
            match flag {
                "--force" if matches!(cmd.as_str(), "install" | "remove" | "purge") => {
                    force = true;
                    args.remove(0);
                }
                "--root" => {
                    if args.len() < 2 {
                        usage();
                    }
                    root = Some(PathBuf::from(&args[1]));
                    args.drain(0..2);
                }
                "--force-confnew" if cmd == "install" => {
                    conf_policy = ConffilePolicy::New;
                    args.remove(0);
                }
                "--force-confold" if cmd == "install" => {
                    conf_policy = ConffilePolicy::Old;
                    args.remove(0);
                }
                "--force-confmiss" if cmd == "install" => {
                    conf_policy = ConffilePolicy::Miss;
                    args.remove(0);
                }
                "--force-confkeep" if cmd == "install" => {
                    conf_policy = ConffilePolicy::Keep;
                    args.remove(0);
                }
                _ => break,
            }
        }
    }
    if args.is_empty() && !matches!(cmd.as_str(), "list" | "status-file" | "triggers") {
        usage();
    }

    let path = status_path();

    match cmd.as_str() {
        "install" => {
            let mut db = match load_db(&path) {
                Ok(d) => d,
                Err(e) => return fail(e),
            };
            let diverts = match Diversions::load(&diversions_path(&path)) {
                Ok(d) => d,
                Err(e) => return fail(format!("cannot load diversions: {e}")),
            };
            for deb in &args {
                let bytes = match std::fs::read(deb) {
                    Ok(b) => b,
                    Err(e) => return fail(format!("cannot read {deb}: {e}")),
                };
                let archive = match DebArchive::parse(&bytes) {
                    Ok(a) => a,
                    Err(e) => return fail(format!("{deb}: {e}")),
                };
                let control = match archive.control() {
                    Ok(c) => c,
                    Err(e) => return fail(format!("{deb}: {e}")),
                };
                let name = control.package().unwrap_or("?").to_string();
                // Payload metadata is needed by both install and upgrade.
                let payload = match archive.data_payload() {
                    Ok(p) => p,
                    Err(e) => return fail(format!("{deb}: {e}")),
                };
                // Apply diversions: a payload path diverted for this
                // package is recorded and unpacked under its diverted name.
                let placed: Vec<(String, &str, &Vec<u8>, u32)> = payload
                    .iter()
                    .map(|(p, d, m)| {
                        let eff = diverts
                            .diverted_name(&format!("/{p}"), &name)
                            .map(payload_path)
                            .unwrap_or(p.as_str());
                        (eff.to_string(), p.as_str(), d, *m)
                    })
                    .collect();
                let pairs: Vec<(String, Vec<u8>)> = placed
                    .iter()
                    .map(|(p, _, d, _)| (p.clone(), (*d).clone()))
                    .collect();
                // Maintainer scripts and the triggers file from control.tar.
                let control_files = match archive.control_payload() {
                    Ok(c) => c,
                    Err(e) => return fail(format!("{deb}: {e}")),
                };
                let triggers_text = control_files
                    .iter()
                    .find(|(n, _, _)| n == "triggers")
                    .map(|(_, d, _)| String::from_utf8_lossy(d).into_owned());
                let scripts: std::collections::BTreeMap<String, (Vec<u8>, u32)> = control_files
                    .into_iter()
                    .filter(|(n, _, _)| SCRIPT_NAMES.contains(&n.as_str()))
                    .map(|(n, d, m)| (n, (d, m)))
                    .collect();
                let old_version = db
                    .get_record(&name)
                    .map(|p| p.version.to_string())
                    .unwrap_or_default();
                let new_version = control.version().map(|v| v.to_string()).unwrap_or_default();
                let upgrading = db.contains(&name) && !force;
                // preinst runs before unpack; only under --root (staging).
                if let Some(root) = &root {
                    let (phase, args): (&str, Vec<String>) = if upgrading {
                        (
                            "preinst",
                            vec!["upgrade".into(), old_version.clone(), new_version.clone()],
                        )
                    } else {
                        ("preinst", vec!["configure".into(), old_version.clone()])
                    };
                    if let Some((data, _)) = scripts.get(phase) {
                        let tmp = std::env::temp_dir().join(format!(
                            "sigmaos-dpkg-{}-{name}-{phase}",
                            std::process::id()
                        ));
                        if let Err(e) = std::fs::write(&tmp, data) {
                            return fail(format!("cannot stage {phase}: {e}"));
                        }
                        let argrefs: Vec<&str> = args.iter().map(String::as_str).collect();
                        if let Err(e) = run_script(&tmp, &argrefs, root) {
                            let _ = std::fs::remove_file(&tmp);
                            return fail(format!("{deb}: {e}"));
                        }
                        let _ = std::fs::remove_file(&tmp);
                    }
                }
                let mut kept_conffiles: Vec<String> = Vec::new();
                let mut suppressed: Vec<String> = Vec::new();
                if db.contains(&name) {
                    if force {
                        // --force on an existing package: drop all state and
                        // reinstall from scratch.
                        if let Err(e) = db.purge(&name) {
                            return fail(format!("{deb}: {e}"));
                        }
                    } else {
                        // dpkg -i semantics: upgrade in place, preserving
                        // locally modified conffiles.
                        let up_root = root.clone().unwrap_or_else(|| PathBuf::from("/"));
                        match db.upgrade_with_policy(&control, &pairs, &up_root, conf_policy) {
                            Ok(outcome) => {
                                kept_conffiles = outcome.kept;
                                suppressed = outcome.suppressed;
                            }
                            Err(e) => return fail(format!("{deb}: {e}")),
                        }
                    }
                }
                if !db.contains(&name) {
                    let result = if force {
                        db.force_install(&control)
                    } else {
                        db.install(&control)
                    };
                    if let Err(e) = result {
                        return fail(format!("{deb}: {e}"));
                    }
                    if let Err(e) = db.record_payload(&name, &pairs) {
                        return fail(format!("{deb}: {e}"));
                    }
                }
                if let Some(root) = &root {
                    for (eff, orig, d, m) in &placed {
                        if kept_conffiles.iter().any(|k| payload_path(k) == *orig)
                            || suppressed.iter().any(|k| payload_path(k) == *orig)
                        {
                            continue;
                        }
                        if let Err(e) = unpack_file(root, eff, d, *m) {
                            return fail(format!("{deb}: {e}"));
                        }
                    }
                }
                for k in &kept_conffiles {
                    println!("kept modified conffile {k}");
                }
                for k in &suppressed {
                    println!("conffile {k} left missing (--force-confmiss)");
                }
                // postinst runs after unpack; persist scripts as info files.
                if let Some(root) = &root {
                    let args: Vec<String> = if upgrading {
                        vec!["upgrade".into(), old_version.clone(), new_version.clone()]
                    } else {
                        vec!["configure".into(), old_version.clone()]
                    };
                    if let Some((data, _)) = scripts.get("postinst") {
                        let tmp = std::env::temp_dir().join(format!(
                            "sigmaos-dpkg-{}-{name}-postinst",
                            std::process::id()
                        ));
                        if let Err(e) = std::fs::write(&tmp, data) {
                            return fail(format!("cannot stage postinst: {e}"));
                        }
                        let argrefs: Vec<&str> = args.iter().map(String::as_str).collect();
                        if let Err(e) = run_script(&tmp, &argrefs, root) {
                            let _ = std::fs::remove_file(&tmp);
                            return fail(format!("{deb}: {e}"));
                        }
                        let _ = std::fs::remove_file(&tmp);
                    }
                }
                // Record this package's trigger interests and collect the
                // explicit triggers it activates plus file triggers matched
                // by its payload paths.
                let tdir = triggers_dir(&path);
                let mut fired: std::collections::BTreeSet<String> =
                    std::collections::BTreeSet::new();
                if let Some(text) = &triggers_text {
                    match sigmaos_dpkg::triggers::parse_triggers(text) {
                        Ok(directives) => {
                            for d in &directives {
                                let res = if d.activate {
                                    fired.insert(d.name.clone());
                                    Ok(())
                                } else if d.name.starts_with('/') {
                                    sigmaos_dpkg::triggers::add_file_interest(
                                        &tdir, &d.name, &name, d.noawait,
                                    )
                                } else {
                                    sigmaos_dpkg::triggers::add_interest(
                                        &tdir, &d.name, &name, d.noawait,
                                    )
                                };
                                if let Err(e) = res {
                                    return fail(format!("{deb}: {e}"));
                                }
                            }
                        }
                        Err(e) => return fail(format!("{deb}: {e}")),
                    }
                }
                for (eff, _, _, _) in &placed {
                    match sigmaos_dpkg::triggers::file_trigger_names(&tdir, eff) {
                        Ok(names) => fired.extend(names),
                        Err(e) => return fail(format!("{deb}: {e}")),
                    }
                }
                // Fire triggers: run each interested package's postinst as
                // `postinst triggered <name> <activating-pkg>`, then clear.
                // Script execution requires --root like other maintainer
                // scripts; without it triggers stay pending.
                if let Some(root) = &root {
                    for t in &fired {
                        let interested = if t.starts_with('/') {
                            sigmaos_dpkg::triggers::file_interested(&tdir, t)
                        } else {
                            sigmaos_dpkg::triggers::interested(&tdir, t)
                        };
                        let pkgs = match interested {
                            Ok(p) => p,
                            Err(e) => return fail(format!("{deb}: {e}")),
                        };
                        for (pkg, _) in pkgs {
                            if pkg == name {
                                continue;
                            }
                            if let Err(e) = maybe_run_script(
                                &info_dir(&path),
                                &pkg,
                                "postinst",
                                &["triggered", t, &name],
                                root,
                            ) {
                                return fail(format!("{pkg}: {e}"));
                            }
                        }
                        let clear_res = if t.starts_with('/') {
                            sigmaos_dpkg::triggers::clear_file_interest(&tdir, t)
                        } else {
                            sigmaos_dpkg::triggers::clear(&tdir, t)
                        };
                        if let Err(e) = clear_res {
                            return fail(format!("{deb}: {e}"));
                        }
                    }
                }
                // Persist the package's triggers file as an info file.
                let trig_info = info_dir(&path).join(format!("{name}.triggers"));
                if let Err(e) = std::fs::create_dir_all(info_dir(&path)) {
                    return fail(format!("cannot create info dir: {e}"));
                }
                match &triggers_text {
                    Some(text) => {
                        if let Err(e) = std::fs::write(&trig_info, text) {
                            return fail(format!("cannot write {}: {e}", trig_info.display()));
                        }
                    }
                    None => match std::fs::remove_file(&trig_info) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => {
                            return fail(format!("cannot remove {}: {e}", trig_info.display()));
                        }
                    },
                }
                if let Err(e) = save_maintainer_scripts(&info_dir(&path), &name, &scripts) {
                    return fail(format!("{deb}: {e}"));
                }
                println!("installed {name} from {deb}");
            }
            if let Err(e) = save_db(&db, &path) {
                return fail(e);
            }
        }
        "remove" | "purge" => {
            let mut db = match load_db(&path) {
                Ok(d) => d,
                Err(e) => return fail(e),
            };
            for pkg in &args {
                // Snapshot payload paths before the state transition so
                // files can be deleted beneath --root afterwards.
                let payload_files: Vec<String> =
                    db.files(pkg).map(|f| f.to_vec()).unwrap_or_default();
                let conf_paths: Vec<String> = db
                    .conffiles(pkg)
                    .map(|c| c.iter().map(|(p, _)| payload_path(p).to_string()).collect())
                    .unwrap_or_default();
                // Maintainer scripts run from the info dir copies persisted
                // at install time (dpkg keeps them in /var/lib/dpkg/info).
                let version = db
                    .get_record(pkg)
                    .map(|p| p.version.to_string())
                    .unwrap_or_default();
                let script_root = root.clone().unwrap_or_else(|| PathBuf::from("/"));
                if let Some(root) = &root {
                    let phase = if cmd == "purge" { "purge" } else { "remove" };
                    if let Err(e) =
                        maybe_run_script(&info_dir(&path), pkg, "prerm", &[phase, &version], root)
                    {
                        return fail(format!("{pkg}: {e}"));
                    }
                }
                // Purge must also delete conffiles that remain after a
                // prior `remove` (their payload list was already cleared).
                let mut to_delete = payload_files.clone();
                if cmd == "purge" {
                    for c in &conf_paths {
                        if !to_delete.contains(c) {
                            to_delete.push(c.clone());
                        }
                    }
                }
                let result = if cmd == "purge" {
                    db.purge_with_force(pkg, force)
                } else {
                    db.remove_with_force(pkg, force).map(|_| ())
                };
                match result {
                    Ok(()) => {
                        println!("{cmd} {pkg}");
                        if let Some(root) = &root {
                            for f in &to_delete {
                                // `remove` keeps conffiles; `purge` deletes all.
                                if cmd == "remove" && conf_paths.contains(f) {
                                    continue;
                                }
                                let full = root.join(f);
                                match std::fs::remove_file(&full) {
                                    Ok(()) => {}
                                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                                    Err(e) => {
                                        return fail(format!(
                                            "cannot remove {}: {e}",
                                            full.display()
                                        ));
                                    }
                                }
                            }
                        }
                        if root.is_some() {
                            let phase = if cmd == "purge" { "purge" } else { "remove" };
                            if let Err(e) = maybe_run_script(
                                &info_dir(&path),
                                pkg,
                                "postrm",
                                &[phase, &version],
                                &script_root,
                            ) {
                                return fail(format!("{pkg}: {e}"));
                            }
                        }
                        if let Err(e) = StatusDb::remove_info_files(&info_dir(&path), pkg) {
                            return fail(format!("cannot remove info files for {pkg}: {e}"));
                        }
                        // Drop the package's trigger interests and its
                        // recorded triggers file.
                        if let Err(e) =
                            sigmaos_dpkg::triggers::remove_pkg(&triggers_dir(&path), pkg)
                        {
                            return fail(format!("cannot clean triggers for {pkg}: {e}"));
                        }
                        let trig_info = info_dir(&path).join(format!("{pkg}.triggers"));
                        match std::fs::remove_file(&trig_info) {
                            Ok(()) => {}
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                            Err(e) => {
                                return fail(format!("cannot remove {}: {e}", trig_info.display()));
                            }
                        }
                        // Maintainer scripts stay until purge: `dpkg -r`
                        // keeps them so a later purge can run the purge
                        // phase scripts.
                        if cmd == "purge" {
                            if let Err(e) = remove_maintainer_scripts(&info_dir(&path), pkg) {
                                return fail(format!("cannot remove scripts for {pkg}: {e}"));
                            }
                        }
                    }
                    Err(e) => return fail(format!("{pkg}: {e}")),
                }
            }
            if let Err(e) = save_db(&db, &path) {
                return fail(e);
            }
        }
        "list" => {
            let db = match load_db(&path) {
                Ok(d) => d,
                Err(e) => return fail(e),
            };
            for name in db.package_names() {
                println!("{name}");
            }
        }
        "info" => {
            if args.len() != 1 {
                usage();
            }
            let db = match load_db(&path) {
                Ok(d) => d,
                Err(e) => return fail(e),
            };
            match db.get_record(&args[0]) {
                Some(p) => print!("{}", p.to_stanza()),
                None => return fail(format!("package not installed: {}", args[0])),
            }
        }
        "files" | "md5sums" | "conffiles" => {
            if args.len() != 1 {
                usage();
            }
            let db = match load_db(&path) {
                Ok(d) => d,
                Err(e) => return fail(e),
            };
            let content = match cmd.as_str() {
                "files" => db.list_file(&args[0]),
                "md5sums" => db.md5sums_file(&args[0]),
                _ => db.conffiles(&args[0]).map(|c| {
                    let mut s = String::new();
                    for (p, m) in c {
                        s.push_str(&format!("{m} {p}\n"));
                    }
                    s
                }),
            };
            match content {
                Some(c) => print!("{c}"),
                None => return fail(format!("no {} data for package: {}", cmd, args[0])),
            }
        }
        "divert" => {
            let dpath = diversions_path(&path);
            let mut divs = match Diversions::load(&dpath) {
                Ok(d) => d,
                Err(e) => return fail(format!("cannot load {}: {e}", dpath.display())),
            };
            let sub = args.first().map(String::as_str).unwrap_or("");
            match sub {
                "add" => {
                    // divert add [--local|--package PKG] [--divert TO] <path>
                    let mut owner: Option<String> = None;
                    let mut divert_to: Option<String> = None;
                    let mut positional: Vec<String> = Vec::new();
                    let mut it = args[1..].iter();
                    while let Some(a) = it.next() {
                        match a.as_str() {
                            "--local" => owner = Some("local".into()),
                            "--package" => match it.next() {
                                Some(p) => owner = Some(p.clone()),
                                None => usage(),
                            },
                            "--divert" => match it.next() {
                                Some(t) => divert_to = Some(t.clone()),
                                None => usage(),
                            },
                            _ => positional.push(a.clone()),
                        }
                    }
                    let Some(file) = positional.first() else {
                        usage();
                    };
                    if !file.starts_with('/') {
                        return fail(format!("diversion path must be absolute: {file}"));
                    }
                    let owner = match owner {
                        Some(o) => o,
                        None => return fail("specify --local or --package"),
                    };
                    let to = divert_to.unwrap_or_else(|| format!("{file}.distrib"));
                    if let Err(e) = divs.add(file, &to, &owner) {
                        return fail(e);
                    }
                    if let Err(e) = divs.save(&dpath) {
                        return fail(format!("cannot save {}: {e}", dpath.display()));
                    }
                    println!("diverting {file} to {to} ({owner})");
                }
                "remove" => {
                    if args.len() != 2 {
                        usage();
                    }
                    match divs.remove(&args[1]) {
                        Ok(_) => {
                            if let Err(e) = divs.save(&dpath) {
                                return fail(format!("cannot save {}: {e}", dpath.display()));
                            }
                            println!("removed diversion for {}", args[1]);
                        }
                        Err(e) => return fail(e),
                    }
                }
                "list" => {
                    let pat = args.get(1).map(String::as_str);
                    for d in divs.iter() {
                        if pat.is_none_or(|p| glob_match(p, &d.path)) {
                            println!("{} -> {} ({})", d.path, d.divert_to, d.owner);
                        }
                    }
                }
                "truename" => {
                    if args.len() != 2 {
                        usage();
                    }
                    match divs.get(&args[1]) {
                        Some(d) => println!("{}", d.divert_to),
                        None => println!("{}", args[1]),
                    }
                }
                _ => usage(),
            }
        }
        "verify" => {
            if args.len() != 1 {
                usage();
            }
            let db = match load_db(&path) {
                Ok(d) => d,
                Err(e) => return fail(e),
            };
            let vroot = env::var("SIGMAOS_DPKG_ROOT")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("/"));
            match db.verify(&vroot, &args[0]) {
                Ok(problems) => {
                    if problems.is_empty() {
                        println!("{}: OK", args[0]);
                    } else {
                        for p in &problems {
                            println!("{}: {p}", args[0]);
                        }
                        return ExitCode::FAILURE;
                    }
                }
                Err(e) => return fail(format!("{}: {e}", args[0])),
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
            match read_control(&bytes) {
                Ok(c) => {
                    for (k, v) in &c.fields {
                        println!("{k}: {v}");
                    }
                }
                Err(e) => return fail(format!("{}: {e}", args[0])),
            }
        }
        "triggers" => {
            let tdir = triggers_dir(&path);
            let mut names = match sigmaos_dpkg::triggers::pending_names(&tdir) {
                Ok(n) => n,
                Err(e) => return fail(format!("cannot list triggers: {e}")),
            };
            names.sort();
            for name in names {
                match sigmaos_dpkg::triggers::interested(&tdir, &name) {
                    Ok(pkgs) => {
                        let list: Vec<String> = pkgs
                            .iter()
                            .map(|(p, na)| {
                                if *na {
                                    format!("{p}/noawait")
                                } else {
                                    p.clone()
                                }
                            })
                            .collect();
                        println!("{name}: {}", list.join(" "));
                    }
                    Err(e) => return fail(format!("trigger {name}: {e}")),
                }
            }
            match sigmaos_dpkg::triggers::file_interests(&tdir) {
                Ok(entries) => {
                    for (watch, pkg, na) in entries {
                        let suffix = if na { "/noawait" } else { "" };
                        println!("file {watch}: {pkg}{suffix}");
                    }
                }
                Err(e) => return fail(format!("cannot list file triggers: {e}")),
            }
        }
        "alternatives" => {
            let adir = alternatives_dir(&path);
            // `--root DIR` may appear anywhere after the subcommand.
            let mut vroot = root.clone().unwrap_or_else(|| PathBuf::from("/"));
            let mut i = 0;
            while i < args.len() {
                if args[i] == "--root" {
                    if i + 1 >= args.len() {
                        usage();
                    }
                    vroot = PathBuf::from(&args[i + 1]);
                    args.drain(i..=i + 1);
                } else {
                    i += 1;
                }
            }
            let mut db = match Alternatives::load(&adir) {
                Ok(d) => d,
                Err(e) => return fail(format!("cannot load {}: {e}", adir.display())),
            };
            // Manual selections live in the /etc/alternatives symlinks,
            // not the group files — restore them before dispatching.
            db.sync_selections(&vroot.join("etc/alternatives"));
            let sub = args.first().map(String::as_str).unwrap_or("");
            let mut dirty = false;
            match sub {
                "install" => {
                    // alternatives install <link> <name> <path> <priority>
                    //     [--slave <link> <target>]...
                    let mut slaves = Vec::new();
                    let mut positional: Vec<String> = Vec::new();
                    let mut it = args[1..].iter();
                    while let Some(a) = it.next() {
                        if a == "--slave" {
                            match (it.next(), it.next()) {
                                (Some(l), Some(t)) => slaves.push((l.clone(), t.clone())),
                                _ => usage(),
                            }
                        } else {
                            positional.push(a.clone());
                        }
                    }
                    if positional.len() != 4 {
                        usage();
                    }
                    let priority: u32 = match positional[3].parse() {
                        Ok(p) => p,
                        Err(_) => return fail(format!("invalid priority: {}", positional[3])),
                    };
                    if let Err(e) = db.install(&positional[0], &positional[2], priority, slaves) {
                        return fail(e);
                    }
                    dirty = true;
                }
                "remove" => {
                    if args.len() < 2 || args.len() > 3 {
                        usage();
                    }
                    let path_arg = args.get(2).map(String::as_str);
                    if let Err(e) = db.remove(&args[1], path_arg) {
                        return fail(e);
                    }
                    dirty = true;
                }
                "auto" | "manual" => {
                    if args.len() != 2 {
                        usage();
                    }
                    let mode = if sub == "auto" {
                        AltMode::Auto
                    } else {
                        AltMode::Manual
                    };
                    if let Err(e) = db.set_mode(&args[1], mode) {
                        return fail(e);
                    }
                    dirty = true;
                }
                "select" => {
                    if args.len() != 3 {
                        usage();
                    }
                    if let Err(e) = db.select(&args[1], &args[2]) {
                        return fail(e);
                    }
                    dirty = true;
                }
                "display" => {
                    if args.len() != 2 {
                        usage();
                    }
                    match db.get(&args[1]) {
                        Some(e) => {
                            println!("link group: {}", e.link);
                            println!("mode: {}", e.mode.as_str());
                            for c in &e.choices {
                                let mark = if e.current.as_deref() == Some(c.path.as_str()) {
                                    "*"
                                } else {
                                    " "
                                };
                                println!(" {mark} {:>5} {}", c.priority, c.path);
                            }
                            for s in &e.slaves {
                                println!("  slave {} -> {}", s.link, s.target);
                            }
                        }
                        None => return fail(format!("no alternatives for {}", args[1])),
                    }
                }
                "list" => {
                    for e in db.iter() {
                        println!("{} -> {}", e.link, e.current.as_deref().unwrap_or("(none)"));
                    }
                }
                _ => usage(),
            }
            if dirty {
                if let Err(e) = db.apply(&adir, &vroot, None) {
                    return fail(format!("cannot apply alternatives: {e}"));
                }
            }
        }
        "status-file" => println!("{}", path.display()),
        _ => usage(),
    }
    ExitCode::SUCCESS
}

/// Minimal glob match supporting `*`/`?` wildcards (dpkg-divert --list).
fn glob_match(pat: &str, s: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pat.chars().collect(), s.chars().collect());
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(sp) = star {
            pi = sp + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}
