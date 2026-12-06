// SPDX-License-Identifier: GPL-3.0-or-later
//! Debian `update-alternatives` database.
//!
//! Mirrors `/var/lib/dpkg/alternatives/<name>` files and the
//! `/etc/alternatives/<name>` symlinks they drive. On-disk format per
//! entry file:
//!
//! ```text
//! auto|manual
//! <link path>
//! <slave link>
//! <slave target>
//! ...
//! <priority>
//! <alternative path>
//! <priority>
//! <alternative path>
//! ```
//!
//! Slave link/target pairs precede the alternative list; the first bare
//! integer line starts the alternatives section.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

/// Errors produced by alternatives operations.
#[derive(Debug)]
pub enum AltError {
    /// Underlying I/O failure.
    Io(std::io::Error),
    /// Malformed alternatives file (line number, 1-based).
    Parse(usize),
    /// Empty or whitespace-only field.
    Empty,
    /// Alternative path already registered for the link.
    Duplicate(String),
    /// Referenced alternative is not registered.
    NoSuch(String),
    /// No alternatives registered for the link.
    NoAlternatives,
}

impl fmt::Display for AltError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "io error: {e}"),
            Self::Parse(n) => write!(f, "malformed alternatives file at line {n}"),
            Self::Empty => write!(f, "field must not be empty"),
            Self::Duplicate(p) => write!(f, "alternative {p} already registered"),
            Self::NoSuch(p) => write!(f, "alternative {p} is not registered"),
            Self::NoAlternatives => write!(f, "no alternatives registered"),
        }
    }
}

impl std::error::Error for AltError {}

impl From<std::io::Error> for AltError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// Selection mode for an alternative group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AltMode {
    /// Highest-priority alternative is selected automatically.
    Auto,
    /// Selection is frozen until changed explicitly.
    Manual,
}

impl AltMode {
    /// String form stored in alternatives files.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Manual => "manual",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "auto" => Some(Self::Auto),
            "manual" => Some(Self::Manual),
            _ => None,
        }
    }
}

/// One selectable alternative.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// Filesystem path of the alternative implementation.
    pub path: String,
    /// Priority; higher wins in auto mode.
    pub priority: u32,
}

/// A slave link/target pair attached to the group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slave {
    /// Path that receives the symlink (e.g. a man page path).
    pub link: String,
    /// Target the slave link points to.
    pub target: String,
}

/// One alternative group (the `/etc/alternatives/<name>` link).
#[derive(Debug, Clone)]
pub struct Alternative {
    /// The link path as registered (e.g. `/usr/bin/vi`).
    pub link: String,
    /// Auto/manual selection mode.
    pub mode: AltMode,
    /// Slave link/target pairs.
    pub slaves: Vec<Slave>,
    /// Registered alternatives, sorted by descending priority.
    pub choices: Vec<Choice>,
    /// Currently selected path, if any.
    pub current: Option<String>,
}

impl Alternative {
    /// Index of the choice that auto mode would select.
    fn best_index(&self) -> Option<usize> {
        self.choices
            .iter()
            .enumerate()
            .max_by_key(|(_, c)| c.priority)
            .map(|(i, _)| i)
    }

    /// Recompute `current` from mode: auto picks the highest priority,
    /// manual keeps the existing selection (or best if unset).
    pub fn refresh(&mut self) {
        match self.mode {
            AltMode::Auto => {
                if let Some(i) = self.best_index() {
                    self.current = Some(self.choices[i].path.clone());
                }
            }
            AltMode::Manual => {
                if self.current.is_none() {
                    if let Some(i) = self.best_index() {
                        self.current = Some(self.choices[i].path.clone());
                    }
                }
            }
        }
    }

    /// Serialize to the dpkg alternatives file format.
    pub fn serialize(&self) -> String {
        let mut out = String::new();
        out.push_str(self.mode.as_str());
        out.push('\n');
        out.push_str(&self.link);
        out.push('\n');
        for s in &self.slaves {
            out.push_str(&s.link);
            out.push('\n');
            out.push_str(&s.target);
            out.push('\n');
        }
        for c in &self.choices {
            out.push_str(&c.priority.to_string());
            out.push('\n');
            out.push_str(&c.path);
            out.push('\n');
        }
        out
    }

    /// Parse one alternatives file. `expected_link` is the link path the
    /// file is registered under (used as a sanity check).
    pub fn parse(text: &str, expected_link: &str) -> Result<Self, AltError> {
        let bad = |n: usize| AltError::Parse(n);
        let lines: Vec<&str> = text.lines().collect();
        if lines.len() < 2 {
            return Err(bad(1));
        }
        let mode = AltMode::parse(lines[0]).ok_or_else(|| bad(1))?;
        let link = lines[1].trim();
        if link.is_empty() {
            return Err(bad(2));
        }
        if link != expected_link {
            return Err(bad(2));
        }
        // Split remaining lines into slave pairs and (priority, path)
        // pairs: the alternatives section starts at the first bare
        // integer line.
        let rest = &lines[2..];
        let mut split = rest.len();
        for (i, l) in rest.iter().enumerate() {
            if l.trim().parse::<u32>().is_ok() {
                split = i;
                break;
            }
        }
        let slave_lines = &rest[..split];
        if !slave_lines.len().is_multiple_of(2) {
            return Err(bad(2 + slave_lines.len()));
        }
        let mut slaves = Vec::with_capacity(slave_lines.len() / 2);
        for pair in slave_lines.as_chunks::<2>().0 {
            slaves.push(Slave {
                link: pair[0].to_string(),
                target: pair[1].to_string(),
            });
        }
        let alt_lines = &rest[split..];
        if !alt_lines.len().is_multiple_of(2) {
            return Err(bad(2 + split + alt_lines.len()));
        }
        let mut choices = Vec::with_capacity(alt_lines.len() / 2);
        for pair in alt_lines.as_chunks::<2>().0 {
            let priority: u32 = pair[0]
                .trim()
                .parse()
                .map_err(|_| bad(2 + split + choices.len() * 2 + 1))?;
            let path = pair[1].trim();
            if path.is_empty() {
                return Err(bad(2 + split + choices.len() * 2 + 2));
            }
            choices.push(Choice {
                path: path.to_string(),
                priority,
            });
        }
        let mut alt = Self {
            link: link.to_string(),
            mode,
            slaves,
            choices,
            current: None,
        };
        alt.refresh();
        Ok(alt)
    }
}

/// The alternatives database: all registered groups.
#[derive(Debug, Default)]
pub struct Alternatives {
    entries: BTreeMap<String, Alternative>,
}

impl Alternatives {
    /// Empty database.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of registered groups.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the database is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Iterate all groups in link-path order.
    pub fn iter(&self) -> impl Iterator<Item = &Alternative> {
        self.entries.values()
    }

    /// Get a group by link path.
    pub fn get(&self, link: &str) -> Option<&Alternative> {
        self.entries.get(link)
    }

    /// Get a mutable group by link path.
    pub fn get_mut(&mut self, link: &str) -> Option<&mut Alternative> {
        self.entries.get_mut(link)
    }

    /// File name used inside the alternatives directory for `link`.
    /// dpkg uses the basename of the link path.
    fn file_name(link: &str) -> String {
        Path::new(link)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| link.to_string())
    }

    /// Register (or update) an alternative for `link`.
    ///
    /// `slaves` are `(link, target)` pairs; `path`/`priority` describe the
    /// new choice. In auto mode the selection is recomputed; in manual
    /// mode an existing selection is preserved.
    pub fn install(
        &mut self,
        link: &str,
        path: &str,
        priority: u32,
        slaves: Vec<(String, String)>,
    ) -> Result<(), AltError> {
        if link.trim().is_empty() || path.trim().is_empty() {
            return Err(AltError::Empty);
        }
        let entry = self.entries.entry(link.to_string()).or_insert_with(|| {
            let mut a = Alternative {
                link: link.to_string(),
                mode: AltMode::Auto,
                slaves: Vec::new(),
                choices: Vec::new(),
                current: None,
            };
            a.refresh();
            a
        });
        // Merge slave definitions (dedup by link).
        for (l, t) in slaves {
            if !entry.slaves.iter().any(|s| s.link == l) {
                entry.slaves.push(Slave { link: l, target: t });
            }
        }
        if entry.choices.iter().any(|c| c.path == path) {
            return Err(AltError::Duplicate(path.to_string()));
        }
        entry.choices.push(Choice {
            path: path.to_string(),
            priority,
        });
        entry.choices.sort_by_key(|c| std::cmp::Reverse(c.priority));
        entry.refresh();
        Ok(())
    }

    /// Remove one alternative path from a group; removes the whole group
    /// when its last choice is removed.
    pub fn remove(&mut self, link: &str, path: Option<&str>) -> Result<(), AltError> {
        let entry = self.entries.get_mut(link).ok_or(AltError::NoAlternatives)?;
        match path {
            Some(p) => {
                let before = entry.choices.len();
                entry.choices.retain(|c| c.path != p);
                if entry.choices.len() == before {
                    return Err(AltError::NoSuch(p.to_string()));
                }
                if entry.current.as_deref() == Some(p) {
                    entry.current = None;
                }
                entry.refresh();
                if entry.choices.is_empty() {
                    self.entries.remove(link);
                }
            }
            None => {
                self.entries.remove(link);
            }
        }
        Ok(())
    }

    /// Set the selection mode.
    pub fn set_mode(&mut self, link: &str, mode: AltMode) -> Result<(), AltError> {
        let entry = self.entries.get_mut(link).ok_or(AltError::NoAlternatives)?;
        entry.mode = mode;
        entry.refresh();
        Ok(())
    }

    /// Explicitly select an alternative path (manual configuration).
    pub fn select(&mut self, link: &str, path: &str) -> Result<(), AltError> {
        let entry = self.entries.get_mut(link).ok_or(AltError::NoAlternatives)?;
        if !entry.choices.iter().any(|c| c.path == path) {
            return Err(AltError::NoSuch(path.to_string()));
        }
        entry.mode = AltMode::Manual;
        entry.current = Some(path.to_string());
        Ok(())
    }

    /// Apply selections to the filesystem: write every group file under
    /// `dir` (the `/var/lib/dpkg`-style state directory) and update the
    /// `/etc/alternatives` symlinks plus the registered link symlinks.
    ///
    /// `root` prefixes all filesystem paths (for `--root` operation);
    /// `etc_alternatives` overrides the alternatives symlink directory
    /// (defaults to `<root>/etc/alternatives`).
    pub fn apply(
        &self,
        dir: &Path,
        root: &Path,
        etc_alternatives: Option<&Path>,
    ) -> Result<(), AltError> {
        let alt_dir = etc_alternatives
            .map(Path::to_path_buf)
            .unwrap_or_else(|| root.join("etc/alternatives"));
        std::fs::create_dir_all(dir)?;
        std::fs::create_dir_all(&alt_dir)?;
        for entry in self.entries.values() {
            // Persist the group file.
            let file = dir.join(Self::file_name(&entry.link));
            std::fs::write(&file, entry.serialize())?;
            // Update the /etc/alternatives symlink.
            let alt_link = alt_dir.join(Self::file_name(&entry.link));
            if let Some(cur) = &entry.current {
                replace_symlink(&alt_link, Path::new(cur))?;
            }
            // Ensure the registered link points into /etc/alternatives.
            let master = root.join(entry.link.trim_start_matches('/'));
            let target = PathBuf::from("/etc/alternatives").join(Self::file_name(&entry.link));
            if !master.exists() && !master.is_symlink() {
                if let Some(parent) = master.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                replace_symlink(&master, &target)?;
            }
        }
        Ok(())
    }

    /// Restore manual selections from existing `/etc/alternatives`
    /// symlinks. The alternatives file format does not record the
    /// current selection — like dpkg, we recover it from the symlink
    /// target under `alt_dir` (e.g. `<root>/etc/alternatives`). Only
    /// manual-mode groups are affected; auto mode always recomputes.
    pub fn sync_selections(&mut self, alt_dir: &Path) {
        for entry in self.entries.values_mut() {
            if entry.mode != AltMode::Manual {
                continue;
            }
            let link = alt_dir.join(Self::file_name(&entry.link));
            let Ok(target) = std::fs::read_link(&link) else {
                continue;
            };
            let target = target.to_string_lossy().into_owned();
            if entry.choices.iter().any(|c| c.path == target) {
                entry.current = Some(target);
            }
        }
    }

    /// Load all groups from an alternatives directory.
    pub fn load(dir: &Path) -> Result<Self, AltError> {
        let mut db = Self::new();
        let rd = match std::fs::read_dir(dir) {
            Ok(r) => r,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(db),
            Err(e) => return Err(e.into()),
        };
        let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        files.sort();
        for f in files {
            if !f.is_file() {
                continue;
            }
            let text = std::fs::read_to_string(&f)?;
            let lines: Vec<&str> = text.lines().collect();
            if lines.len() < 2 {
                return Err(AltError::Parse(1));
            }
            let link = lines[1].trim().to_string();
            if link.is_empty() {
                return Err(AltError::Parse(2));
            }
            let entry = Alternative::parse(&text, &link)?;
            db.entries.insert(link, entry);
        }
        Ok(db)
    }
}

/// Atomically replace `link` with a symlink to `target`.
fn replace_symlink(link: &Path, target: &Path) -> Result<(), AltError> {
    let tmp = link.with_extension("sigmaos-tmp");
    let _ = std::fs::remove_file(&tmp);
    std::os::unix::fs::symlink(target, &tmp)?;
    std::fs::rename(&tmp, link)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aaa_install_auto_selects_highest_priority() {
        // Arrange
        let mut db = Alternatives::new();
        // Act
        db.install("/usr/bin/x", "/usr/bin/x.a", 10, vec![])
            .unwrap();
        db.install("/usr/bin/x", "/usr/bin/x.b", 50, vec![])
            .unwrap();
        // Assert
        let e = db.get("/usr/bin/x").unwrap();
        assert_eq!(e.current.as_deref(), Some("/usr/bin/x.b"));
        assert_eq!(e.mode, AltMode::Auto);
    }

    #[test]
    fn aaa_manual_select_pins_choice() {
        // Arrange
        let mut db = Alternatives::new();
        db.install("/usr/bin/x", "/usr/bin/x.a", 10, vec![])
            .unwrap();
        db.install("/usr/bin/x", "/usr/bin/x.b", 50, vec![])
            .unwrap();
        // Act
        db.select("/usr/bin/x", "/usr/bin/x.a").unwrap();
        db.install("/usr/bin/x", "/usr/bin/x.c", 99, vec![])
            .unwrap();
        // Assert — manual mode keeps the pinned selection
        let e = db.get("/usr/bin/x").unwrap();
        assert_eq!(e.current.as_deref(), Some("/usr/bin/x.a"));
        assert_eq!(e.mode, AltMode::Manual);
    }

    #[test]
    fn aaa_duplicate_rejected() {
        // Arrange
        let mut db = Alternatives::new();
        db.install("/usr/bin/x", "/usr/bin/x.a", 1, vec![]).unwrap();
        // Act & Assert
        assert!(matches!(
            db.install("/usr/bin/x", "/usr/bin/x.a", 2, vec![]),
            Err(AltError::Duplicate(_))
        ));
    }

    #[test]
    fn aaa_serialize_parse_roundtrip() {
        // Arrange
        let mut db = Alternatives::new();
        db.install(
            "/usr/bin/vi",
            "/usr/bin/vim.basic",
            50,
            vec![(
                "/usr/share/man/man1/vi.1.gz".into(),
                "/usr/share/man/man1/vim.1.gz".into(),
            )],
        )
        .unwrap();
        db.install("/usr/bin/vi", "/usr/bin/nvi", 30, vec![])
            .unwrap();
        let e = db.get("/usr/bin/vi").unwrap().clone();
        // Act
        let text = e.serialize();
        let back = Alternative::parse(&text, "/usr/bin/vi").unwrap();
        // Assert
        assert_eq!(back.mode, AltMode::Auto);
        assert_eq!(back.slaves.len(), 1);
        assert_eq!(back.choices.len(), 2);
        assert_eq!(back.current.as_deref(), Some("/usr/bin/vim.basic"));
    }

    #[test]
    fn aaa_apply_and_load_roundtrip() {
        // Arrange
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let mut db = Alternatives::new();
        db.install("/usr/bin/pager", "/usr/bin/less", 50, vec![])
            .unwrap();
        // Act
        db.apply(&dir.path().join("alternatives"), &root, None)
            .unwrap();
        let loaded = Alternatives::load(&dir.path().join("alternatives")).unwrap();
        // Assert
        assert_eq!(loaded.len(), 1);
        let e = loaded.get("/usr/bin/pager").unwrap();
        assert_eq!(e.current.as_deref(), Some("/usr/bin/less"));
        // /etc/alternatives/pager symlink exists under root
        let link = root.join("etc/alternatives/pager");
        assert!(link.is_symlink());
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            PathBuf::from("/usr/bin/less")
        );
        // master link created pointing into /etc/alternatives
        let master = root.join("usr/bin/pager");
        assert_eq!(
            std::fs::read_link(&master).unwrap(),
            PathBuf::from("/etc/alternatives/pager")
        );
    }

    #[test]
    fn aaa_remove_last_choice_drops_group() {
        // Arrange
        let mut db = Alternatives::new();
        db.install("/usr/bin/x", "/usr/bin/x.a", 1, vec![]).unwrap();
        // Act
        db.remove("/usr/bin/x", Some("/usr/bin/x.a")).unwrap();
        // Assert
        assert!(db.get("/usr/bin/x").is_none());
    }
}
