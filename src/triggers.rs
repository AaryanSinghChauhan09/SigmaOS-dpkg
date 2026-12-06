// SPDX-License-Identifier: GPL-3.0-or-later
//! dpkg trigger support (`/var/lib/dpkg/triggers` compatible).
//!
//! Packages may ship a `triggers` file in `control.tar` declaring
//! trigger interests and activations:
//!
//! ```text
//! interest <name-or-path>
//! interest-noawait <name-or-path>
//! activate <name>
//! activate-noawait <name>
//! ```
//!
//! Explicit triggers are tracked as files under the triggers directory:
//! `triggers/<name>` holds one `pkg` or `pkg/noawait` line per
//! interested package. File triggers (absolute paths) are tracked in
//! `triggers/File` as `<path> <pkg>/<noawait>` lines. On activation the
//! interested packages' `postinst` is invoked as
//! `postinst triggered <name> <activating-package>`.

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};

/// A parsed directive from a package's `triggers` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerDirective {
    /// `true` for `activate*`, `false` for `interest*`.
    pub activate: bool,
    /// `true` for the `*-noawait` variants.
    pub noawait: bool,
    /// Trigger name (explicit) or absolute path (file trigger).
    pub name: String,
}

/// Errors produced by trigger operations.
#[derive(Debug)]
pub enum TriggerError {
    /// I/O failure under the triggers directory.
    Io(std::io::Error),
    /// A trigger name would escape the triggers directory.
    UnsafeName(String),
    /// A line in a trigger file is malformed.
    CorruptLine(PathBuf),
}

impl fmt::Display for TriggerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "io error: {e}"),
            Self::UnsafeName(n) => write!(f, "unsafe trigger name: {n}"),
            Self::CorruptLine(p) => write!(f, "corrupt trigger file: {}", p.display()),
        }
    }
}

impl std::error::Error for TriggerError {}

impl From<std::io::Error> for TriggerError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// Parse a package `triggers` file into directives. Blank lines and `#`
/// comments are skipped; unknown directives are rejected.
pub fn parse_triggers(text: &str) -> Result<Vec<TriggerDirective>, TriggerError> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let (Some(kind), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
            return Err(TriggerError::CorruptLine(PathBuf::from("<triggers>")));
        };
        let (activate, noawait) = match kind {
            "interest" => (false, false),
            "interest-noawait" => (false, true),
            "activate" => (true, false),
            "activate-noawait" => (true, true),
            _ => return Err(TriggerError::CorruptLine(PathBuf::from("<triggers>"))),
        };
        if !name_ok(name) {
            return Err(TriggerError::UnsafeName(name.to_string()));
        }
        out.push(TriggerDirective {
            activate,
            noawait,
            name: name.to_string(),
        });
    }
    Ok(out)
}

/// Trigger names must be relative paths or absolute file paths — never
/// contain `..` components that could escape the triggers directory.
fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && !name.split('/').any(|c| c == "..")
        && name != "."
        && !name.contains('\t')
        && !name.contains('\n')
}

/// Resolve `triggers/<name>` beneath `dir`, rejecting traversal.
fn trigger_file(dir: &Path, name: &str) -> Result<PathBuf, TriggerError> {
    if !name_ok(name) {
        return Err(TriggerError::UnsafeName(name.to_string()));
    }
    Ok(dir.join(name))
}

/// Packages interested in an explicit trigger: `(pkg, noawait)` pairs.
pub fn interested(dir: &Path, name: &str) -> Result<Vec<(String, bool)>, TriggerError> {
    let path = trigger_file(dir, name)?;
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(TriggerError::Io(e)),
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match line.rsplit_once('/') {
            Some((pkg, "noawait")) if !pkg.is_empty() => out.push((pkg.to_string(), true)),
            _ if !line.contains('/') => out.push((line.to_string(), false)),
            _ => return Err(TriggerError::CorruptLine(path.clone())),
        }
    }
    Ok(out)
}

/// Record `pkg`'s interest in explicit trigger `name` (deduplicated).
pub fn add_interest(dir: &Path, name: &str, pkg: &str, noawait: bool) -> Result<(), TriggerError> {
    let path = trigger_file(dir, name)?;
    let mut existing = interested(dir, name)?;
    if existing.iter().any(|(p, _)| p == pkg) {
        return Ok(());
    }
    existing.push((pkg.to_string(), noawait));
    write_interest_file(&path, &existing)
}

fn write_interest_file(path: &Path, entries: &[(String, bool)]) -> Result<(), TriggerError> {
    let mut out = String::new();
    for (pkg, noawait) in entries {
        if *noawait {
            out.push_str(&format!("{pkg}/noawait\n"));
        } else {
            out.push_str(&format!("{pkg}\n"));
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, out)?;
    Ok(())
}

/// Remove all pending state for `name` (after triggers are processed).
pub fn clear(dir: &Path, name: &str) -> Result<(), TriggerError> {
    let path = trigger_file(dir, name)?;
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(TriggerError::Io(e)),
    }
}

/// File-trigger watch entries from `triggers/File`:
/// `(watched-path, pkg, noawait)`.
pub fn file_interests(dir: &Path) -> Result<Vec<(String, String, bool)>, TriggerError> {
    let path = dir.join("File");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(TriggerError::Io(e)),
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((watch, rest)) = line.split_once(' ') else {
            return Err(TriggerError::CorruptLine(path.clone()));
        };
        let (pkg, noawait) = match rest.rsplit_once('/') {
            Some((p, "noawait")) => (p.to_string(), true),
            _ => (rest.to_string(), false),
        };
        if !watch.starts_with('/') || pkg.is_empty() {
            return Err(TriggerError::CorruptLine(path.clone()));
        }
        out.push((watch.to_string(), pkg, noawait));
    }
    Ok(out)
}

/// Record `pkg`'s file-trigger interest in absolute path `watch`.
pub fn add_file_interest(
    dir: &Path,
    watch: &str,
    pkg: &str,
    noawait: bool,
) -> Result<(), TriggerError> {
    if !watch.starts_with('/') {
        return Err(TriggerError::UnsafeName(watch.to_string()));
    }
    let mut entries = file_interests(dir)?;
    if entries.iter().any(|(w, p, _)| w == watch && p == pkg) {
        return Ok(());
    }
    entries.push((watch.to_string(), pkg.to_string(), noawait));
    entries.sort();
    let mut out = String::new();
    for (w, p, na) in &entries {
        if *na {
            out.push_str(&format!("{w} {p}/noawait\n"));
        } else {
            out.push_str(&format!("{w} {p}\n"));
        }
    }
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join("File"), out)?;
    Ok(())
}

/// Find file triggers matched by an installed payload path. A watched
/// path matches itself and anything beneath it (directory triggers).
pub fn file_trigger_names(dir: &Path, payload_path: &str) -> Result<Vec<String>, TriggerError> {
    let abs = format!("/{payload_path}");
    let mut names = BTreeSet::new();
    for (watch, _, _) in file_interests(dir)? {
        if abs == watch || abs.starts_with(&format!("{watch}/")) {
            names.insert(watch);
        }
    }
    Ok(names.into_iter().collect())
}

/// Packages interested in the file trigger at `watch`:
/// `(pkg, noawait)` pairs.
pub fn file_interested(dir: &Path, watch: &str) -> Result<Vec<(String, bool)>, TriggerError> {
    Ok(file_interests(dir)?
        .into_iter()
        .filter(|(w, _, _)| w == watch)
        .map(|(_, p, na)| (p, na))
        .collect())
}

/// Clear pending state for the file trigger at `watch` (drop its `File`
/// entries after processing).
pub fn clear_file_interest(dir: &Path, watch: &str) -> Result<(), TriggerError> {
    let kept: Vec<(String, String, bool)> = file_interests(dir)?
        .into_iter()
        .filter(|(w, _, _)| w != watch)
        .collect();
    let mut out = String::new();
    for (w, p, na) in &kept {
        if *na {
            out.push_str(&format!("{w} {p}/noawait\n"));
        } else {
            out.push_str(&format!("{w} {p}\n"));
        }
    }
    std::fs::write(dir.join("File"), out)?;
    Ok(())
}

/// Remove every trace of `pkg` from all trigger files (on remove/purge).
pub fn remove_pkg(dir: &Path, pkg: &str) -> Result<(), TriggerError> {
    // Explicit trigger files: drop matching lines; delete emptied files.
    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(TriggerError::Io(e)),
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_file() || path.file_name().is_some_and(|n| n == "File") {
            continue;
        }
        let text = std::fs::read_to_string(&path)?;
        let kept: Vec<&str> = text
            .lines()
            .filter(|l| {
                let l = l.trim();
                l != pkg && !l.starts_with(&format!("{pkg}/"))
            })
            .collect();
        if kept.is_empty() {
            std::fs::remove_file(&path)?;
        } else if kept.len() != text.lines().count() {
            write_interest_file(&path, &interest_entries(&kept))?;
        }
    }
    // File triggers: drop matching entries.
    let entries = file_interests(dir)?;
    let kept: Vec<(String, String, bool)> =
        entries.into_iter().filter(|(_, p, _)| p != pkg).collect();
    if kept.len() != file_interests(dir)?.len() {
        let mut out = String::new();
        for (w, p, na) in &kept {
            if *na {
                out.push_str(&format!("{w} {p}/noawait\n"));
            } else {
                out.push_str(&format!("{w} {p}\n"));
            }
        }
        std::fs::write(dir.join("File"), out)?;
    }
    Ok(())
}

fn interest_entries(lines: &[&str]) -> Vec<(String, bool)> {
    lines
        .iter()
        .map(|l| match l.rsplit_once('/') {
            Some((p, "noawait")) => (p.to_string(), true),
            _ => (l.to_string(), false),
        })
        .collect()
}

/// All trigger names with pending interest (for `triggers` listing).
pub fn pending_names(dir: &Path) -> Result<Vec<String>, TriggerError> {
    let mut names = Vec::new();
    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(names),
        Err(e) => return Err(TriggerError::Io(e)),
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_file() {
            if let Some(n) = path.file_name().and_then(|n| n.to_str()) {
                if n != "File" && n != "Lock" && n != "Unincorp" {
                    names.push(n.to_string());
                }
            }
        }
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_directive_kinds() {
        // Arrange
        let text = "interest foo\ninterest-noawait /etc/bar\nactivate baz\nactivate-noawait qux\n";
        // Act
        let d = parse_triggers(text).unwrap();
        // Assert
        assert_eq!(d.len(), 4);
        assert_eq!(d[0].name, "foo");
        assert!(!d[0].activate && !d[0].noawait);
        assert!(d[1].noawait && !d[1].activate);
        assert!(d[2].activate);
        assert!(d[3].activate && d[3].noawait);
    }

    #[test]
    fn rejects_unknown_directive() {
        assert!(parse_triggers("bogus x\n").is_err());
    }

    #[test]
    fn interest_roundtrip() {
        // Arrange
        let dir = std::env::temp_dir().join(format!("trig-{}", std::process::id()));
        // Act
        add_interest(&dir, "ldconfig", "libc6", true).unwrap();
        add_interest(&dir, "ldconfig", "zlib1g", false).unwrap();
        // Assert
        let list = interested(&dir, "ldconfig").unwrap();
        assert_eq!(list.len(), 2);
        assert!(list.iter().any(|(p, na)| p == "libc6" && *na));
        assert!(list.iter().any(|(p, na)| p == "zlib1g" && !*na));
        clear(&dir, "ldconfig").unwrap();
        assert!(interested(&dir, "ldconfig").unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_trigger_prefix_match() {
        // Arrange
        let dir = std::env::temp_dir().join(format!("trigf-{}", std::process::id()));
        add_file_interest(&dir, "/usr/share/mime", "shared-mime-info", true).unwrap();
        // Act & Assert
        assert_eq!(
            file_trigger_names(&dir, "usr/share/mime/packages/foo.xml").unwrap(),
            vec!["/usr/share/mime".to_string()]
        );
        assert!(file_trigger_names(&dir, "etc/hostname").unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsafe_name_rejected() {
        assert!(trigger_file(Path::new("/tmp"), "../escape").is_err());
        assert!(parse_triggers("interest ../x\n").is_err());
    }

    #[test]
    fn remove_pkg_clears_interests() {
        // Arrange
        let dir = std::env::temp_dir().join(format!("trigr-{}", std::process::id()));
        add_interest(&dir, "ldconfig", "libc6", false).unwrap();
        add_interest(&dir, "ldconfig", "zlib1g", false).unwrap();
        add_file_interest(&dir, "/usr/share/x", "libc6", false).unwrap();
        // Act
        remove_pkg(&dir, "libc6").unwrap();
        // Assert
        let list = interested(&dir, "ldconfig").unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].0, "zlib1g");
        assert!(file_interests(&dir).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
