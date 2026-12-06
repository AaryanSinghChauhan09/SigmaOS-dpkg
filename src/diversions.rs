// SPDX-License-Identifier: GPL-3.0-or-later
//! dpkg diversions (`/var/lib/dpkg/diversions` compatible).
//!
//! A diversion records that a package's copy of a path is installed under
//! a different name, freeing the original path. The on-disk format is
//! three lines per diversion:
//!
//! ```text
//! <original-path>
//! <diverted-to-path>
//! <owner>
//! ```
//!
//! `owner` is `local` (every package is diverted) or the name of the one
//! package whose copy is *not* diverted.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

/// A single diversion record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diversion {
    /// Absolute path being diverted (e.g. `/usr/bin/foo`).
    pub path: String,
    /// Name the diverted copy is installed under.
    pub divert_to: String,
    /// `local` or the package exempt from diversion.
    pub owner: String,
}

/// Errors produced by diversion operations.
#[derive(Debug)]
pub enum DiversionError {
    /// I/O failure reading or writing the diversions file.
    Io(std::io::Error),
    /// The diversions file is malformed (1-based line number).
    CorruptLine(usize),
    /// The requested path is not diverted.
    NotDiverted(String),
    /// A diversion for the path already exists.
    AlreadyDiverted(String),
}

impl fmt::Display for DiversionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "io error: {e}"),
            Self::CorruptLine(n) => write!(f, "corrupt diversions line {n}"),
            Self::NotDiverted(p) => write!(f, "no diversion for {p}"),
            Self::AlreadyDiverted(p) => write!(f, "already diverted: {p}"),
        }
    }
}

impl std::error::Error for DiversionError {}

impl From<std::io::Error> for DiversionError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// In-memory diversion table, keyed by original path.
#[derive(Debug, Clone, Default)]
pub struct Diversions {
    table: BTreeMap<String, Diversion>,
}

impl Diversions {
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of recorded diversions.
    pub fn len(&self) -> usize {
        self.table.len()
    }

    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }

    /// All diversions in path order.
    pub fn iter(&self) -> impl Iterator<Item = &Diversion> {
        self.table.values()
    }

    /// Look up the diversion for an absolute path.
    pub fn get(&self, path: &str) -> Option<&Diversion> {
        self.table.get(path)
    }

    /// Add a diversion. `path` and `divert_to` must be absolute.
    /// `owner` is `local` or a package name.
    pub fn add(&mut self, path: &str, divert_to: &str, owner: &str) -> Result<(), DiversionError> {
        if !path.starts_with('/') || !divert_to.starts_with('/') {
            return Err(DiversionError::CorruptLine(0));
        }
        if self.table.contains_key(path) {
            return Err(DiversionError::AlreadyDiverted(path.to_string()));
        }
        self.table.insert(
            path.to_string(),
            Diversion {
                path: path.to_string(),
                divert_to: divert_to.to_string(),
                owner: owner.to_string(),
            },
        );
        Ok(())
    }

    /// Remove the diversion for `path`.
    pub fn remove(&mut self, path: &str) -> Result<Diversion, DiversionError> {
        self.table
            .remove(path)
            .ok_or_else(|| DiversionError::NotDiverted(path.to_string()))
    }

    /// Resolve the effective install name for `abs_path` shipped by
    /// `pkg`. Returns `None` when the path is not diverted for this
    /// package (the owner package's copy keeps the original name).
    pub fn diverted_name(&self, abs_path: &str, pkg: &str) -> Option<&str> {
        let d = self.table.get(abs_path)?;
        if d.owner == "local" || d.owner != pkg {
            Some(d.divert_to.as_str())
        } else {
            None
        }
    }

    /// Load a diversions file in dpkg format. A missing file yields an
    /// empty table; groups must be exactly three lines.
    pub fn load(path: &Path) -> Result<Self, DiversionError> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::new()),
            Err(e) => return Err(DiversionError::Io(e)),
        };
        let lines: Vec<&str> = text.lines().collect();
        if !lines.len().is_multiple_of(3) {
            return Err(DiversionError::CorruptLine(lines.len()));
        }
        let mut table = BTreeMap::new();
        for (i, chunk) in lines.as_chunks::<3>().0.iter().enumerate() {
            let lineno = i * 3 + 1;
            let (orig, to, owner) = (chunk[0], chunk[1], chunk[2]);
            if !orig.starts_with('/') || !to.starts_with('/') || owner.is_empty() {
                return Err(DiversionError::CorruptLine(lineno));
            }
            table.insert(
                orig.to_string(),
                Diversion {
                    path: orig.to_string(),
                    divert_to: to.to_string(),
                    owner: owner.to_string(),
                },
            );
        }
        Ok(Self { table })
    }

    /// Write the table in dpkg's three-lines-per-diversion format.
    pub fn save(&self, path: &Path) -> Result<(), DiversionError> {
        let mut out = String::new();
        for d in self.table.values() {
            out.push_str(&format!("{}\n{}\n{}\n", d.path, d.divert_to, d.owner));
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, out)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_list_remove_roundtrip() {
        // Arrange
        let mut d = Diversions::new();
        // Act
        d.add("/usr/bin/foo", "/usr/bin/foo.distrib", "local")
            .unwrap();
        // Assert
        assert_eq!(d.len(), 1);
        assert_eq!(d.get("/usr/bin/foo").unwrap().owner, "local");
        assert!(d.remove("/usr/bin/foo").is_ok());
        assert!(d.is_empty());
    }

    #[test]
    fn diverted_name_respects_owner() {
        // Arrange
        let mut d = Diversions::new();
        d.add("/usr/bin/foo", "/usr/bin/foo.other", "myapp")
            .unwrap();
        // Act & Assert — owner's own copy is not diverted
        assert!(d.diverted_name("/usr/bin/foo", "myapp").is_none());
        assert_eq!(
            d.diverted_name("/usr/bin/foo", "otherpkg"),
            Some("/usr/bin/foo.other")
        );
        // local diversions divert everyone
        d.add("/etc/bar", "/etc/bar.local", "local").unwrap();
        assert_eq!(d.diverted_name("/etc/bar", "myapp"), Some("/etc/bar.local"));
    }

    #[test]
    fn save_load_roundtrip() {
        // Arrange
        let dir = std::env::temp_dir().join(format!("diversions-{}", std::process::id()));
        let path = dir.join("diversions");
        let mut d = Diversions::new();
        d.add("/usr/bin/foo", "/usr/bin/foo.distrib", "captain")
            .unwrap();
        // Act
        d.save(&path).unwrap();
        let loaded = Diversions::load(&path).unwrap();
        // Assert
        assert_eq!(loaded.len(), 1);
        assert_eq!(
            loaded.get("/usr/bin/foo").unwrap().divert_to,
            "/usr/bin/foo.distrib"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_missing_file_is_empty() {
        // Arrange
        let path = std::env::temp_dir().join("diversions-nonexistent");
        // Act
        let d = Diversions::load(&path).unwrap();
        // Assert
        assert!(d.is_empty());
    }

    #[test]
    fn corrupt_triple_rejected() {
        // Arrange
        let dir = std::env::temp_dir().join(format!("diversions-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("diversions");
        std::fs::write(&path, "/a\n/b\n").unwrap();
        // Act & Assert
        assert!(matches!(
            Diversions::load(&path),
            Err(DiversionError::CorruptLine(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
