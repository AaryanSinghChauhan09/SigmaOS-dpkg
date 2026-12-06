// SPDX-License-Identifier: GPL-3.0-or-later
//! dpkg status database for the SigmaOS dpkg component.
//!
//! Tracks installed packages, enforces `Depends`/`Pre-Depends` satisfaction
//! on install, and computes dependency-ordered install plans.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use crate::control::{Control, DebianVersion, Dependency};

/// Errors produced by status-database operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DbError {
    /// A required dependency is not satisfied by any installed package.
    UnsatisfiedDependency(String),
    /// The package is already installed.
    AlreadyInstalled(String),
    /// The package is not installed.
    NotInstalled(String),
    /// Removing the package would break a dependent that stays installed.
    ReverseDependency(String),
    /// Control metadata is invalid for database insertion.
    InvalidPackage(String),
    /// A dependency cycle was detected during ordering.
    DependencyCycle(Vec<String>),
    /// The package is marked `Essential: yes` and removal requires --force.
    EssentialProtected(String),
}

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsatisfiedDependency(d) => write!(f, "unsatisfied dependency: {d}"),
            Self::AlreadyInstalled(p) => write!(f, "package already installed: {p}"),
            Self::NotInstalled(p) => write!(f, "package not installed: {p}"),
            Self::ReverseDependency(d) => {
                write!(f, "removal blocked by dependent package: {d}")
            }
            Self::InvalidPackage(p) => write!(f, "invalid package metadata: {p}"),
            Self::DependencyCycle(c) => write!(f, "dependency cycle detected: {}", c.join(" -> ")),
            Self::EssentialProtected(p) => {
                write!(
                    f,
                    "essential package cannot be removed without --force: {p}"
                )
            }
        }
    }
}

impl std::error::Error for DbError {}

/// Installation state of a package in the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallState {
    /// Fully installed and configured.
    Installed,
    /// Only conffiles remain (removed but not purged).
    ConfigFiles,
}

/// A package record in the status database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledPackage {
    pub name: String,
    pub version: DebianVersion,
    pub architecture: String,
    pub depends: Vec<Dependency>,
    pub pre_depends: Vec<Dependency>,
    /// Names this package `Provides` (version-less for now).
    pub provides: Vec<String>,
    /// Payload file paths installed by this package (`dpkg -L` data).
    pub files: Vec<String>,
    /// MD5 checksums of payload files at install time (`dpkg -V` data),
    /// stored as `(path, hex-md5)` pairs.
    pub md5sums: Vec<(String, String)>,
    /// Configuration files shipped by the package, as `(path, md5)` pairs
    /// from the `Conffiles` control field. These survive `remove` and are
    /// only deleted by `purge`.
    pub conffiles: Vec<(String, String)>,
    /// `Essential: yes` packages cannot be removed without `--force`.
    pub essential: bool,
    pub state: InstallState,
}

impl InstalledPackage {
    /// Render this record as a dpkg-status stanza (`/var/lib/dpkg/status`
    /// format). Fields not tracked by this component are omitted.
    pub fn to_stanza(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("Package: {}\n", self.name));
        let status = match self.state {
            InstallState::Installed => "install ok installed",
            InstallState::ConfigFiles => "deinstall ok config-files",
        };
        out.push_str(&format!("Status: {status}\n"));
        out.push_str("Priority: optional\n");
        out.push_str("Section: unknown\n");
        out.push_str("Installed-Size: 0\n");
        out.push_str(&format!("Architecture: {}\n", self.architecture));
        if self.essential {
            out.push_str("Essential: yes\n");
        }
        if !self.version.to_string().is_empty() {
            out.push_str(&format!("Version: {}\n", self.version));
        }
        if !self.depends.is_empty() {
            let deps = self
                .depends
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            out.push_str(&format!("Depends: {deps}\n"));
        }
        if !self.pre_depends.is_empty() {
            let deps = self
                .pre_depends
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            out.push_str(&format!("Pre-Depends: {deps}\n"));
        }
        if !self.provides.is_empty() {
            out.push_str(&format!("Provides: {}\n", self.provides.join(", ")));
        }
        if !self.conffiles.is_empty() {
            out.push_str("Conffiles:\n");
            for (path, md5) in &self.conffiles {
                out.push_str(&format!(" {md5} {path}\n"));
            }
        }
        out.push('\n');
        out
    }
}

/// In-memory dpkg status database.
#[derive(Debug, Clone, Default)]
pub struct StatusDb {
    packages: BTreeMap<String, InstalledPackage>,
}

/// Policy for resolving conffile changes during upgrade, mirroring
/// dpkg's `--force-conf*` options. The default ([`ConffilePolicy::Keep`])
/// preserves locally modified conffiles, equivalent to answering "keep
/// the local version" at dpkg's conffile prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ConffilePolicy {
    /// Keep the locally modified version (default; non-interactive
    /// equivalent of answering "N" at the conffile prompt).
    #[default]
    Keep,
    /// Always install the new version from the package
    /// (`--force-confnew`).
    New,
    /// Always keep the old version (`--force-confold`); identical to
    /// `Keep` in non-interactive operation since only locally modified
    /// conffiles can conflict.
    Old,
    /// Leave missing conffiles missing instead of recreating them
    /// (`--force-confmiss`).
    Miss,
}

/// Result of [`StatusDb::upgrade_with_policy`]: `kept` paths must not
/// be overwritten during unpack; `suppressed` paths (missing conffiles
/// under [`ConffilePolicy::Miss`]) are additionally dropped from the
/// package's file metadata so they are not written or verified.
#[derive(Debug, Clone, Default)]
pub struct UpgradeOutcome {
    /// Conffiles preserved because the on-disk copy was locally
    /// modified (or kept by policy).
    pub kept: Vec<String>,
    /// Payload paths suppressed entirely (missing conffiles under
    /// `ConffilePolicy::Miss`).
    pub suppressed: Vec<String>,
}

impl StatusDb {
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of fully installed packages.
    pub fn len(&self) -> usize {
        self.packages
            .values()
            .filter(|p| p.state == InstallState::Installed)
            .count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Look up an installed package by name.
    pub fn get(&self, name: &str) -> Option<&InstalledPackage> {
        self.packages
            .get(name)
            .filter(|p| p.state == InstallState::Installed)
    }

    /// Look up a package record in any state, including `ConfigFiles`.
    pub fn get_record(&self, name: &str) -> Option<&InstalledPackage> {
        self.packages.get(name)
    }

    /// Whether a record exists for `name` in any state (including
    /// `ConfigFiles` — removed but not purged).
    pub fn contains(&self, name: &str) -> bool {
        self.packages.contains_key(name)
    }

    /// Conffiles `(path, md5)` for a package in any state.
    pub fn conffiles(&self, name: &str) -> Option<&[(String, String)]> {
        self.packages.get(name).map(|p| p.conffiles.as_slice())
    }

    /// List all installed package names.
    pub fn package_names(&self) -> Vec<&str> {
        self.packages
            .values()
            .filter(|p| p.state == InstallState::Installed)
            .map(|p| p.name.as_str())
            .collect()
    }

    /// Check whether a dependency entry is satisfied by the database.
    /// Any one `|` alternative is sufficient. Versioned requirements can only
    /// be met by a real installed package; `Provides` entries satisfy only
    /// unversioned requirements.
    pub fn satisfies(&self, dep: &Dependency) -> bool {
        dep.alternatives
            .iter()
            .any(|alt| match self.get(&alt.name) {
                Some(pkg) => match &alt.relation {
                    None => true,
                    Some((rel, req)) => rel.satisfied_by(&pkg.version, req),
                },
                None => {
                    alt.relation.is_none()
                        && self.packages.values().any(|p| {
                            p.state == InstallState::Installed
                                && p.provides.iter().any(|x| x == &alt.name)
                        })
                }
            })
    }

    /// All hard dependencies (`Depends` + `Pre-Depends`) of an installed package.
    fn hard_deps(pkg: &InstalledPackage) -> impl Iterator<Item = &Dependency> {
        pkg.depends.iter().chain(pkg.pre_depends.iter())
    }

    /// Build an [`InstalledPackage`] record from a control stanza.
    fn record_from_control(control: &Control) -> Result<InstalledPackage, DbError> {
        let name = control
            .package()
            .map_err(|e| DbError::InvalidPackage(e.to_string()))?
            .to_string();
        let version = control
            .version()
            .map_err(|e| DbError::InvalidPackage(e.to_string()))?;
        let depends = control
            .dependencies("Depends")
            .map_err(|e| DbError::InvalidPackage(e.to_string()))?;
        let pre_depends = control
            .dependencies("Pre-Depends")
            .map_err(|e| DbError::InvalidPackage(e.to_string()))?;
        let provides = control
            .get("Provides")
            .map(|v| {
                v.split(',')
                    .filter_map(|s| s.split_whitespace().next().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        Ok(InstalledPackage {
            name,
            version,
            architecture: control.get("Architecture").unwrap_or("all").to_string(),
            depends,
            pre_depends,
            provides,
            files: Vec::new(),
            md5sums: Vec::new(),
            conffiles: parse_conffiles(control.get("Conffiles")),
            essential: control.get("Essential") == Some("yes"),
            state: InstallState::Installed,
        })
    }

    /// Install a package described by its control stanza.
    ///
    /// Fails fast when the package is already installed or any `Depends` /
    /// `Pre-Depends` entry is unsatisfied.
    pub fn install(&mut self, control: &Control) -> Result<(), DbError> {
        let record = Self::record_from_control(control)?;
        if self.get(&record.name).is_some() {
            return Err(DbError::AlreadyInstalled(record.name));
        }
        // Verify all hard dependencies against the pre-insert state.
        for dep in record.depends.iter().chain(record.pre_depends.iter()) {
            if !self.satisfies(dep) {
                return Err(DbError::UnsatisfiedDependency(dep_display(dep)));
            }
        }
        self.packages.insert(record.name.clone(), record);
        Ok(())
    }

    /// Upgrade an installed (or config-files) package to the version
    /// described by `control`, recording `payload` metadata.
    ///
    /// Conffile handling mirrors dpkg: when the shipped md5 changed, the
    /// on-disk file is compared against the previously recorded md5. An
    /// unmodified (or missing) conffile is replaced; a locally modified
    /// one is kept and its path is returned in the `kept` list so the
    /// caller can skip overwriting it during unpack.
    ///
    /// `root` is the filesystem root the package is installed under; pass
    /// `/` for a real system or a staging dir. Dependency checks apply
    /// like [`StatusDb::install`].
    pub fn upgrade(
        &mut self,
        control: &Control,
        payload: &[(String, Vec<u8>)],
        root: &std::path::Path,
    ) -> Result<Vec<String>, DbError> {
        self.upgrade_with_policy(control, payload, root, ConffilePolicy::Keep)
            .map(|o| o.kept)
    }

    /// [`StatusDb::upgrade`] with an explicit [`ConffilePolicy`].
    pub fn upgrade_with_policy(
        &mut self,
        control: &Control,
        payload: &[(String, Vec<u8>)],
        root: &std::path::Path,
        policy: ConffilePolicy,
    ) -> Result<UpgradeOutcome, DbError> {
        let mut record = Self::record_from_control(control)?;
        let name = record.name.clone();
        let old = self
            .packages
            .get(&name)
            .cloned()
            .ok_or_else(|| DbError::NotInstalled(name.clone()))?;
        for dep in record.depends.iter().chain(record.pre_depends.iter()) {
            if !self.satisfies(dep) {
                return Err(DbError::UnsatisfiedDependency(dep_display(dep)));
            }
        }
        let mut kept = Vec::new();
        let mut suppressed = Vec::new();
        for (path, new_md5) in &record.conffiles {
            let old_md5 = old
                .conffiles
                .iter()
                .find(|(p, _)| p == path)
                .map(|(_, m)| m.as_str());
            let on_disk = std::fs::read(root.join(path.trim_start_matches('/')));
            let adopt = match policy {
                ConffilePolicy::New => true,
                ConffilePolicy::Miss if on_disk.is_err() => {
                    // A missing conffile stays missing and is dropped from
                    // the package's file metadata entirely.
                    suppressed.push(path.clone());
                    continue;
                }
                ConffilePolicy::Miss => true,
                ConffilePolicy::Keep | ConffilePolicy::Old => match old_md5 {
                    Some(o) if o == new_md5 => true,
                    Some(o) => match on_disk {
                        Ok(data) => md5_hex(&data) == o,
                        Err(_) => true, // missing conffile is recreated
                    },
                    None => true, // newly added conffile
                },
            };
            if !adopt {
                kept.push(path.clone());
            }
        }
        if !suppressed.is_empty() {
            record.conffiles.retain(|(p, _)| !suppressed.contains(p));
        }
        record.files = payload
            .iter()
            .filter(|(p, _)| !suppressed.contains(p))
            .map(|(p, _)| p.clone())
            .collect();
        record.md5sums = payload
            .iter()
            .filter(|(p, _)| !suppressed.contains(p))
            .map(|(p, data)| (p.clone(), md5_hex(data)))
            .collect();
        self.packages.insert(name, record);
        Ok(UpgradeOutcome { kept, suppressed })
    }

    /// Install without dependency verification (explicit administrator
    /// override, like `dpkg --force-depends`).
    pub fn force_install(&mut self, control: &Control) -> Result<(), DbError> {
        let record = Self::record_from_control(control)?;
        if self.get(&record.name).is_some() {
            return Err(DbError::AlreadyInstalled(record.name));
        }
        self.packages.insert(record.name.clone(), record);
        Ok(())
    }

    /// Remove a package (`dpkg -r` semantics): the record stays in the
    /// database in `ConfigFiles` state with payload metadata cleared, and
    /// its conffiles are preserved until [`StatusDb::purge`]. Refuses
    /// when another installed package hard-depends on it, mirroring
    /// dpkg's reverse-dependency protection.
    pub fn remove(&mut self, name: &str) -> Result<InstalledPackage, DbError> {
        self.remove_with_force(name, false)
    }

    /// [`StatusDb::remove`] with an explicit `--force` override for
    /// `Essential: yes` packages.
    pub fn remove_with_force(
        &mut self,
        name: &str,
        force: bool,
    ) -> Result<InstalledPackage, DbError> {
        let pkg = self
            .get(name)
            .ok_or_else(|| DbError::NotInstalled(name.to_string()))?;
        if pkg.essential && !force {
            return Err(DbError::EssentialProtected(name.to_string()));
        }
        let mut without = self.clone();
        without.packages.remove(name);
        for pkg in self.packages.values() {
            if pkg.name == name || pkg.state != InstallState::Installed {
                continue;
            }
            for dep in Self::hard_deps(pkg) {
                if self.satisfies(dep) && !without.satisfies(dep) {
                    return Err(DbError::ReverseDependency(pkg.name.clone()));
                }
            }
        }
        let pkg = self.packages.get_mut(name).expect("checked above");
        pkg.state = InstallState::ConfigFiles;
        pkg.files.clear();
        pkg.md5sums.clear();
        Ok(pkg.clone())
    }

    /// Record the payload files (and their MD5 checksums) installed by a
    /// package — the data behind `dpkg -L` and `dpkg -V`.
    pub fn record_payload(
        &mut self,
        name: &str,
        payload: &[(String, Vec<u8>)],
    ) -> Result<(), DbError> {
        let pkg = self
            .packages
            .get_mut(name)
            .ok_or_else(|| DbError::NotInstalled(name.to_string()))?;
        pkg.files = payload.iter().map(|(p, _)| p.clone()).collect();
        pkg.md5sums = payload
            .iter()
            .map(|(p, data)| (p.clone(), md5_hex(data)))
            .collect();
        Ok(())
    }

    /// Installed payload paths for a package (`dpkg -L` equivalent).
    pub fn files(&self, name: &str) -> Option<&[String]> {
        self.get(name).map(|p| p.files.as_slice())
    }

    /// Render the `md5sums` info-file content for a package.
    pub fn md5sums_file(&self, name: &str) -> Option<String> {
        let pkg = self.get(name)?;
        let mut out = String::new();
        for (path, sum) in &pkg.md5sums {
            out.push_str(&format!("{sum}  {path}\n"));
        }
        Some(out)
    }

    /// Render the `.list` info-file content for a package.
    pub fn list_file(&self, name: &str) -> Option<String> {
        let pkg = self.get(name)?;
        let mut out = String::new();
        for path in &pkg.files {
            out.push_str(path);
            out.push('\n');
        }
        Some(out)
    }

    /// Verify installed payload files against recorded MD5sums
    /// (`dpkg -V` equivalent). `root` is the filesystem root the package
    /// was installed under (e.g. `/` or a chroot path). Returns one
    /// description per missing or modified file.
    pub fn verify(&self, root: &std::path::Path, name: &str) -> Result<Vec<String>, DbError> {
        let pkg = self
            .get(name)
            .ok_or_else(|| DbError::NotInstalled(name.to_string()))?;
        let mut problems = Vec::new();
        for (path, expected) in &pkg.md5sums {
            let full = root.join(path);
            match std::fs::read(&full) {
                Ok(data) => {
                    if md5_hex(&data) != *expected {
                        problems.push(format!("{path}: checksum differs"));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    problems.push(format!("{path}: missing"));
                }
                Err(e) => problems.push(format!("{path}: unreadable: {e}")),
            }
        }
        Ok(problems)
    }

    /// Write dpkg-info files (`<pkg>.list`, `<pkg>.md5sums`) into `info_dir`.
    pub fn save_info_files(&self, info_dir: &std::path::Path) -> std::io::Result<()> {
        std::fs::create_dir_all(info_dir)?;
        for pkg in self.packages.values() {
            if pkg.state != InstallState::Installed {
                continue;
            }
            if !pkg.files.is_empty() {
                let mut list = String::new();
                for p in &pkg.files {
                    list.push_str(p);
                    list.push('\n');
                }
                std::fs::write(info_dir.join(format!("{}.list", pkg.name)), list)?;
            }
            if !pkg.md5sums.is_empty() {
                let mut sums = String::new();
                for (p, s) in &pkg.md5sums {
                    sums.push_str(&format!("{s}  {p}\n"));
                }
                std::fs::write(info_dir.join(format!("{}.md5sums", pkg.name)), sums)?;
            }
        }
        Ok(())
    }

    /// Load payload metadata (`files`, `md5sums`) from a directory of
    /// `<pkg>.list` / `<pkg>.md5sums` info files into matching records.
    pub fn load_info_files(&mut self, info_dir: &std::path::Path) -> std::io::Result<()> {
        let entries = match std::fs::read_dir(info_dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        for entry in entries.flatten() {
            let fname = entry.file_name();
            let fname = fname.to_string_lossy();
            if let Some(pkg_name) = fname.strip_suffix(".list") {
                if let Some(pkg) = self.packages.get_mut(pkg_name) {
                    if let Ok(text) = std::fs::read_to_string(entry.path()) {
                        pkg.files = text
                            .lines()
                            .map(str::trim)
                            .filter(|l| !l.is_empty())
                            .map(String::from)
                            .collect();
                    }
                }
            } else if let Some(pkg_name) = fname.strip_suffix(".md5sums") {
                if let Some(pkg) = self.packages.get_mut(pkg_name) {
                    if let Ok(text) = std::fs::read_to_string(entry.path()) {
                        pkg.md5sums = text
                            .lines()
                            .filter_map(|l| {
                                let (sum, path) = l.split_once("  ")?;
                                Some((path.trim().to_string(), sum.trim().to_string()))
                            })
                            .collect();
                    }
                }
            }
        }
        Ok(())
    }

    /// Delete `<pkg>.list` / `<pkg>.md5sums` info files (missing files are OK).
    pub fn remove_info_files(info_dir: &std::path::Path, name: &str) -> std::io::Result<()> {
        for ext in ["list", "md5sums"] {
            let p = info_dir.join(format!("{name}.{ext}"));
            match std::fs::remove_file(&p) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Write dpkg-info files (`<pkg>.list`, `<pkg>.md5sums`) under
    /// `<root>/var/lib/dpkg/info/`, mirroring the real dpkg layout.
    pub fn save_info_dir(&self, root: &std::path::Path) -> std::io::Result<()> {
        self.save_info_files(&root.join("var/lib/dpkg/info"))
    }

    /// Purge all state for a package entirely.
    pub fn purge(&mut self, name: &str) -> Result<(), DbError> {
        self.purge_with_force(name, false)
    }

    /// [`StatusDb::purge`] with an explicit `--force` override for
    /// `Essential: yes` packages.
    pub fn purge_with_force(&mut self, name: &str, force: bool) -> Result<(), DbError> {
        let pkg = self
            .get_record(name)
            .ok_or_else(|| DbError::NotInstalled(name.to_string()))?;
        if pkg.essential && !force {
            return Err(DbError::EssentialProtected(name.to_string()));
        }
        self.packages
            .remove(name)
            .map(|_| ())
            .ok_or_else(|| DbError::NotInstalled(name.to_string()))
    }

    /// Load a status database from dpkg-status stanza text. Dependency
    /// checks are bypassed — the file is assumed to be a consistent snapshot.
    pub fn load_status(text: &str) -> Self {
        let mut db = Self::new();
        for stanza in crate::control::Control::parse_all(text) {
            let Ok(name) = stanza.package().map(str::to_string) else {
                continue;
            };
            let Ok(version) = stanza.version() else {
                continue;
            };
            let state = match stanza.get("Status") {
                Some(s) if s.contains("config-files") => InstallState::ConfigFiles,
                _ => InstallState::Installed,
            };
            let record = InstalledPackage {
                name: name.clone(),
                version,
                architecture: stanza.get("Architecture").unwrap_or("all").to_string(),
                depends: stanza.dependencies("Depends").unwrap_or_default(),
                pre_depends: stanza.dependencies("Pre-Depends").unwrap_or_default(),
                provides: stanza
                    .get("Provides")
                    .map(|v| {
                        v.split(',')
                            .filter_map(|s| s.split_whitespace().next().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default(),
                files: Vec::new(),
                md5sums: Vec::new(),
                conffiles: parse_conffiles(stanza.get("Conffiles")),
                essential: stanza.get("Essential") == Some("yes"),
                state,
            };
            db.packages.insert(name, record);
        }
        db
    }

    /// Serialize the database to dpkg-status stanza text.
    pub fn to_status(&self) -> String {
        let mut out = String::new();
        for pkg in self.packages.values() {
            out.push_str(&pkg.to_stanza());
        }
        out
    }

    /// Load a status database from a file path.
    pub fn load_status_file(path: &std::path::Path) -> std::io::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(Self::load_status(&text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::new()),
            Err(e) => Err(e),
        }
    }

    /// Write the database to a file path atomically (temp + rename).
    pub fn save_status_file(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, self.to_status())?;
        std::fs::rename(&tmp, path)
    }

    /// Compute a dependency-safe install order for `names` via Kahn's
    /// algorithm over the hard-dependency graph restricted to the requested
    /// set plus already-installed packages (which are treated as satisfied).
    pub fn install_order(&self, names: &[String]) -> Result<Vec<String>, DbError> {
        let wanted: BTreeSet<&str> = names.iter().map(String::as_str).collect();
        // Edges: package -> its wanted hard dependencies that are also in `names`.
        let mut deps_of: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        let mut dependents: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        let mut in_degree: BTreeMap<&str, usize> = BTreeMap::new();

        for name in &wanted {
            in_degree.insert(name, 0);
        }

        for name in &wanted {
            // Look up metadata from db if installed, else caller must supply;
            // here we only order among installed/requested records present in db.
            let Some(pkg) = self.get(name) else {
                continue;
            };
            let mut set = BTreeSet::new();
            for dep in Self::hard_deps(pkg) {
                for alt in &dep.alternatives {
                    if wanted.contains(alt.name.as_str()) && alt.name != *name {
                        set.insert(alt.name.as_str());
                    }
                }
            }
            deps_of.insert(name, set);
        }
        for (pkg, deps) in &deps_of {
            for d in deps {
                dependents.entry(d).or_default().insert(pkg);
            }
        }
        for (pkg, deps) in &deps_of {
            in_degree.insert(pkg, deps.len());
        }

        let mut queue: VecDeque<&str> = in_degree
            .iter()
            .filter(|(_, &d)| d == 0)
            .map(|(&n, _)| n)
            .collect();
        let mut order = Vec::new();
        while let Some(n) = queue.pop_front() {
            order.push(n.to_string());
            if let Some(deps) = dependents.get(n) {
                for dep in deps {
                    let d = in_degree.get_mut(dep).expect("tracked");
                    *d -= 1;
                    if *d == 0 {
                        queue.push_back(dep);
                    }
                }
            }
        }
        if order.len() != wanted.len() {
            let remaining: Vec<String> = wanted
                .iter()
                .filter(|n| !order.iter().any(|o| o == *n))
                .map(|s| s.to_string())
                .collect();
            return Err(DbError::DependencyCycle(remaining));
        }
        Ok(order)
    }
}

/// Hex-encoded MD5 digest, matching dpkg's md5sums format.
fn md5_hex(data: &[u8]) -> String {
    use md5::Digest;
    format!("{:x}", md5::Md5::digest(data))
}

/// Parse a `Conffiles` control value into `(path, md5)` pairs.
///
/// The stanza parser unfolds continuation lines with single spaces, so
/// the value arrives as `md5 path md5 path ...`. A 32-hex-digit token
/// starts a new entry; remaining tokens (rejoined with spaces) form the
/// path. Conffile paths cannot contain spaces per Debian policy, but
/// rejoining keeps odd-but-possible paths intact.
fn parse_conffiles(value: Option<&str>) -> Vec<(String, String)> {
    let Some(v) = value else {
        return Vec::new();
    };
    let tokens: Vec<&str> = v.split_whitespace().collect();
    let is_md5 = |t: &str| t.len() == 32 && t.chars().all(|c| c.is_ascii_hexdigit());
    let mut out = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        if !is_md5(tokens[i]) {
            i += 1;
            continue;
        }
        let md5 = tokens[i].to_string();
        i += 1;
        let mut path = String::new();
        while i < tokens.len() && !is_md5(tokens[i]) {
            if !path.is_empty() {
                path.push(' ');
            }
            path.push_str(tokens[i]);
            i += 1;
        }
        if !path.is_empty() {
            out.push((path, md5));
        }
    }
    out
}

/// Human-readable rendering of a dependency for error messages.
fn dep_display(dep: &Dependency) -> String {
    dep.alternatives
        .iter()
        .map(|a| match &a.relation {
            Some((rel, v)) => format!("{} ({:?} {})", a.name, rel, v),
            None => a.name.clone(),
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control(pkg: &str, ver: &str, deps: &str) -> Control {
        let text = format!(
            "Package: {pkg}\nVersion: {ver}\nArchitecture: amd64\nMaintainer: T <t@t>\n{}\nDescription: x\n",
            if deps.is_empty() { String::new() } else { format!("Depends: {deps}\n") }
        );
        Control::parse(&text).unwrap()
    }

    fn essential_control(pkg: &str, ver: &str) -> Control {
        let text = format!(
            "Package: {pkg}\nVersion: {ver}\nArchitecture: amd64\nMaintainer: T <t@t>\nEssential: yes\nDescription: x\n"
        );
        Control::parse(&text).unwrap()
    }

    #[test]
    fn essential_package_refuses_remove_unless_forced() {
        // Arrange
        let mut db = StatusDb::new();
        db.install(&essential_control("base-files", "12.0"))
            .unwrap();
        // Act + Assert — plain remove/purge are refused
        assert!(matches!(
            db.remove("base-files"),
            Err(DbError::EssentialProtected(_))
        ));
        assert!(matches!(
            db.purge("base-files"),
            Err(DbError::EssentialProtected(_))
        ));
        assert_eq!(db.len(), 1);
        // Act + Assert — --force bypasses the protection
        db.remove_with_force("base-files", true).unwrap();
        db.purge_with_force("base-files", true).unwrap();
        assert_eq!(db.len(), 0);
    }

    #[test]
    fn essential_flag_roundtrips_through_status() {
        // Arrange
        let mut db = StatusDb::new();
        db.install(&essential_control("systemd", "252")).unwrap();
        // Act
        let text = db.to_status();
        let loaded = StatusDb::load_status(&text);
        // Assert
        assert!(loaded.get("systemd").unwrap().essential);
        assert!(text.contains("Essential: yes"));
    }

    #[test]
    fn installs_package_without_deps() {
        // Arrange
        let mut db = StatusDb::new();
        // Act
        db.install(&control("hello", "1.0-1", "")).unwrap();
        // Assert
        assert_eq!(db.len(), 1);
        assert!(db.get("hello").is_some());
    }

    #[test]
    fn install_rejects_unsatisfied_dep() {
        // Arrange
        let mut db = StatusDb::new();
        // Act & Assert
        assert!(matches!(
            db.install(&control("app", "1.0", "libc6 (>= 2.34)")),
            Err(DbError::UnsatisfiedDependency(_))
        ));
    }

    #[test]
    fn install_succeeds_when_dep_present() {
        // Arrange
        let mut db = StatusDb::new();
        db.install(&control("libc6", "2.36-9", "")).unwrap();
        // Act
        db.install(&control("app", "1.0", "libc6 (>= 2.34)"))
            .unwrap();
        // Assert
        assert_eq!(db.len(), 2);
    }

    #[test]
    fn install_rejects_too_old_dep_version() {
        // Arrange
        let mut db = StatusDb::new();
        db.install(&control("libc6", "2.30-1", "")).unwrap();
        // Act & Assert
        assert!(matches!(
            db.install(&control("app", "1.0", "libc6 (>= 2.34)")),
            Err(DbError::UnsatisfiedDependency(_))
        ));
    }

    #[test]
    fn alternative_dependency_satisfied_by_either() {
        // Arrange
        let mut db = StatusDb::new();
        db.install(&control("musl", "1.2", "")).unwrap();
        // Act
        db.install(&control("app", "1.0", "libc6 | musl")).unwrap();
        // Assert
        assert!(db.get("app").is_some());
    }

    #[test]
    fn double_install_rejected() {
        // Arrange
        let mut db = StatusDb::new();
        db.install(&control("hello", "1.0-1", "")).unwrap();
        // Act & Assert
        assert!(matches!(
            db.install(&control("hello", "1.0-2", "")),
            Err(DbError::AlreadyInstalled(_))
        ));
    }

    #[test]
    fn remove_blocked_by_reverse_dep() {
        // Arrange
        let mut db = StatusDb::new();
        db.install(&control("libc6", "2.36-9", "")).unwrap();
        db.install(&control("app", "1.0", "libc6")).unwrap();
        // Act & Assert
        assert!(matches!(
            db.remove("libc6"),
            Err(DbError::ReverseDependency(_))
        ));
    }

    #[test]
    fn remove_leaf_package_succeeds() {
        // Arrange
        let mut db = StatusDb::new();
        db.install(&control("app", "1.0", "")).unwrap();
        // Act
        let rec = db.remove("app").unwrap();
        // Assert
        assert_eq!(rec.name, "app");
        assert!(db.get("app").is_none());
        assert!(matches!(db.remove("app"), Err(DbError::NotInstalled(_))));
    }

    #[test]
    fn status_stanza_roundtrip() {
        // Arrange
        let mut db = StatusDb::new();
        db.install(&control("app", "1.0-1", "liba (>= 1.0)"))
            .unwrap_err();
        db.force_install(&control("liba", "2.0-1", "")).unwrap();
        db.force_install(&control("app", "1.0-1", "liba (>= 1.0)"))
            .unwrap();
        // Act
        let text = db.to_status();
        let loaded = StatusDb::load_status(&text);
        // Assert
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded.get("app").unwrap().version.to_string(), "1.0-1");
        assert!(text.contains("Status: install ok installed"));
        assert!(text.contains("Depends: liba (>= 1.0)"));
    }

    #[test]
    fn load_status_parses_real_dpkg_format() {
        // Arrange — mirrors /var/lib/dpkg/status stanza layout.
        let text = concat!(
            "Package: bash\n",
            "Status: install ok installed\n",
            "Priority: optional\n",
            "Section: shells\n",
            "Installed-Size: 7200\n",
            "Maintainer: Someone <s@x>\n",
            "Architecture: amd64\n",
            "Version: 5.2.21-2ubuntu4\n",
            "Depends: base-files (>= 2.1.12),\n",
            " debianutils (>= 5.6-0.1)\n",
            "Description: GNU Bourne Again SHell\n",
            " long description\n",
            "\n",
            "Package: orphan\n",
            "Status: deinstall ok config-files\n",
            "Version: 0.1-1\n",
            "Architecture: all\n",
            "\n",
        );
        // Act
        let db = StatusDb::load_status(text);
        // Assert
        assert_eq!(db.len(), 1);
        let bash = db.get("bash").unwrap();
        assert_eq!(bash.version.to_string(), "5.2.21-2ubuntu4");
        assert_eq!(bash.depends.len(), 2);
        assert!(db.get("orphan").is_none());
    }

    #[test]
    fn record_payload_and_verify() {
        // Arrange
        let mut db = StatusDb::new();
        db.force_install(&control("hello", "1.0-1", "")).unwrap();
        let payload = vec![
            ("usr/bin/hello".to_string(), b"#!/bin/sh\n".to_vec()),
            ("etc/hello.conf".to_string(), b"key=value\n".to_vec()),
        ];
        // Act
        db.record_payload("hello", &payload).unwrap();
        // Assert
        assert_eq!(db.files("hello").unwrap().len(), 2);
        let sums = db.md5sums_file("hello").unwrap();
        assert!(sums.contains("usr/bin/hello"));
        assert!(sums.split_whitespace().next().unwrap().len() == 32);
    }

    #[test]
    fn verify_detects_modified_and_missing_files() {
        // Arrange
        let dir = std::env::temp_dir().join(format!("dpkg-verify-{}", std::process::id()));
        let root = dir.join("root");
        std::fs::create_dir_all(root.join("usr/bin")).unwrap();
        let mut db = StatusDb::new();
        db.force_install(&control("hello", "1.0-1", "")).unwrap();
        db.record_payload(
            "hello",
            &[("usr/bin/hello".to_string(), b"good\n".to_vec())],
        )
        .unwrap();
        std::fs::write(root.join("usr/bin/hello"), b"tampered\n").unwrap();
        // Act
        let problems = db.verify(&root, "hello").unwrap();
        // Assert
        assert_eq!(problems, vec!["usr/bin/hello: checksum differs"]);
        std::fs::remove_file(root.join("usr/bin/hello")).unwrap();
        let problems = db.verify(&root, "hello").unwrap();
        assert_eq!(problems, vec!["usr/bin/hello: missing"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn info_files_roundtrip() {
        // Arrange
        let dir = std::env::temp_dir().join(format!("dpkg-info-rt-{}", std::process::id()));
        let mut db = StatusDb::new();
        db.force_install(&control("hello", "1.0-1", "")).unwrap();
        db.record_payload("hello", &[("usr/bin/hello".to_string(), b"x".to_vec())])
            .unwrap();
        // Act
        db.save_info_files(&dir).unwrap();
        let mut loaded = StatusDb::new();
        loaded
            .force_install(&control("hello", "1.0-1", ""))
            .unwrap();
        loaded.load_info_files(&dir).unwrap();
        // Assert
        assert_eq!(
            loaded.files("hello").unwrap(),
            &["usr/bin/hello".to_string()]
        );
        assert!(loaded
            .md5sums_file("hello")
            .unwrap()
            .contains("usr/bin/hello"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_info_dir_writes_dpkg_layout() {
        // Arrange
        let dir = std::env::temp_dir().join(format!("dpkg-info-{}", std::process::id()));
        let mut db = StatusDb::new();
        db.force_install(&control("hello", "1.0-1", "")).unwrap();
        db.record_payload("hello", &[("usr/bin/hello".to_string(), b"x".to_vec())])
            .unwrap();
        // Act
        db.save_info_dir(&dir).unwrap();
        // Assert
        let list = std::fs::read_to_string(dir.join("var/lib/dpkg/info/hello.list")).unwrap();
        assert_eq!(list, "usr/bin/hello\n");
        let sums = std::fs::read_to_string(dir.join("var/lib/dpkg/info/hello.md5sums")).unwrap();
        assert!(sums.contains("  usr/bin/hello"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_order_respects_deps() {
        // Arrange
        let mut db = StatusDb::new();
        db.install(&control("liba", "1.0", "")).unwrap();
        db.install(&control("libb", "1.0", "liba")).unwrap();
        db.install(&control("app", "1.0", "liba, libb")).unwrap();
        // Act
        let order = db
            .install_order(&["app".to_string(), "libb".to_string(), "liba".to_string()])
            .unwrap();
        // Assert
        let pos = |n: &str| order.iter().position(|o| o == n).unwrap();
        assert!(pos("liba") < pos("libb"));
        assert!(pos("libb") < pos("app"));
    }

    fn control_with_conffiles(pkg: &str, ver: &str, conf: &str) -> Control {
        // `conf` lines are "md5 path" pairs emitted as Conffiles continuations.
        let mut text = format!(
            "Package: {pkg}\nVersion: {ver}\nArchitecture: amd64\nMaintainer: T <t@t>\nConffiles:\n"
        );
        for line in conf.lines() {
            text.push(' ');
            text.push_str(line);
            text.push('\n');
        }
        text.push_str("Description: x\n");
        Control::parse(&text).unwrap()
    }

    #[test]
    fn conffiles_parsed_and_roundtripped() {
        // Arrange
        let md5 = "0123456789abcdef0123456789abcdef";
        let ctl = control_with_conffiles("nginx", "1.0", &format!("{md5} /etc/nginx/nginx.conf"));
        let mut db = StatusDb::new();
        // Act
        db.install(&ctl).unwrap();
        let text = db.to_status();
        let loaded = StatusDb::load_status(&text);
        // Assert
        let conf = loaded.conffiles("nginx").unwrap();
        assert_eq!(conf.len(), 1);
        assert_eq!(conf[0].0, "/etc/nginx/nginx.conf");
        assert_eq!(conf[0].1, md5);
        assert!(text.contains("Conffiles:"));
    }

    #[test]
    fn remove_keeps_conffiles_as_config_files() {
        // Arrange
        let md5 = "0123456789abcdef0123456789abcdef";
        let mut db = StatusDb::new();
        db.install(&control_with_conffiles(
            "nginx",
            "1.0",
            &format!("{md5} /etc/nginx/nginx.conf"),
        ))
        .unwrap();
        // Act
        db.remove("nginx").unwrap();
        // Assert
        assert!(db.get("nginx").is_none());
        assert!(db.contains("nginx"));
        assert_eq!(db.conffiles("nginx").unwrap().len(), 1);
        assert_eq!(db.len(), 0);
        // purge drops the record entirely
        db.purge("nginx").unwrap();
        assert!(!db.contains("nginx"));
    }

    #[test]
    fn upgrade_keeps_locally_modified_conffile() {
        // Arrange — install v1, place a *modified* conffile on disk, upgrade to v2
        // whose package ships a different md5 for the same path.
        let dir = std::env::temp_dir().join(format!("dpkg-conf-{}", std::process::id()));
        let conf_path = dir.join("etc/app/app.conf");
        std::fs::create_dir_all(conf_path.parent().unwrap()).unwrap();

        let old_md5 = md5_hex(b"version 1\n");
        let mut db = StatusDb::new();
        db.install(&control_with_conffiles(
            "app",
            "1.0",
            &format!("{old_md5} etc/app/app.conf"),
        ))
        .unwrap();
        std::fs::write(&conf_path, b"user edited\n").unwrap();

        let new_md5 = md5_hex(b"version 2\n");
        let payload = vec![("etc/app/app.conf".to_string(), b"version 2\n".to_vec())];

        // Act
        let kept = db
            .upgrade(
                &control_with_conffiles("app", "2.0", &format!("{new_md5} etc/app/app.conf")),
                &payload,
                &dir,
            )
            .unwrap();

        // Assert — user's version is kept, record updated to v2
        assert_eq!(kept, vec!["etc/app/app.conf".to_string()]);
        assert_eq!(db.get("app").unwrap().version.to_string(), "2.0");
        assert_eq!(std::fs::read(&conf_path).unwrap(), b"user edited\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn upgrade_adopts_conffile_when_unmodified() {
        // Arrange — on-disk conffile matches the old shipped md5.
        let dir = std::env::temp_dir().join(format!("dpkg-conf2-{}", std::process::id()));
        let conf_path = dir.join("etc/app/app.conf");
        std::fs::create_dir_all(conf_path.parent().unwrap()).unwrap();

        let old_md5 = md5_hex(b"version 1\n");
        let mut db = StatusDb::new();
        db.install(&control_with_conffiles(
            "app",
            "1.0",
            &format!("{old_md5} etc/app/app.conf"),
        ))
        .unwrap();
        std::fs::write(&conf_path, b"version 1\n").unwrap();

        let new_md5 = md5_hex(b"version 2\n");
        let payload = vec![("etc/app/app.conf".to_string(), b"version 2\n".to_vec())];

        // Act
        let kept = db
            .upgrade(
                &control_with_conffiles("app", "2.0", &format!("{new_md5} etc/app/app.conf")),
                &payload,
                &dir,
            )
            .unwrap();

        // Assert — unmodified conffile is adopted (empty kept list)
        assert!(kept.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn confnew_policy_overwrites_modified_conffile() {
        // Arrange — same setup as the keep-policy test.
        let dir = std::env::temp_dir().join(format!("dpkg-confnew-{}", std::process::id()));
        let conf_path = dir.join("etc/app/app.conf");
        std::fs::create_dir_all(conf_path.parent().unwrap()).unwrap();

        let old_md5 = md5_hex(b"version 1\n");
        let mut db = StatusDb::new();
        db.install(&control_with_conffiles(
            "app",
            "1.0",
            &format!("{old_md5} etc/app/app.conf"),
        ))
        .unwrap();
        std::fs::write(&conf_path, b"user edited\n").unwrap();

        let new_md5 = md5_hex(b"version 2\n");
        let payload = vec![("etc/app/app.conf".to_string(), b"version 2\n".to_vec())];
        let control2 = control_with_conffiles("app", "2.0", &format!("{new_md5} etc/app/app.conf"));

        // Act
        let outcome = db
            .upgrade_with_policy(&control2, &payload, &dir, ConffilePolicy::New)
            .unwrap();

        // Assert — nothing kept; unpack may overwrite
        assert!(outcome.kept.is_empty());
        assert!(outcome.suppressed.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn confmiss_policy_suppresses_missing_conffile() {
        // Arrange — conffile recorded but absent on disk.
        let dir = std::env::temp_dir().join(format!("dpkg-confmiss-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let old_md5 = md5_hex(b"version 1\n");
        let mut db = StatusDb::new();
        db.install(&control_with_conffiles(
            "app",
            "1.0",
            &format!("{old_md5} etc/app/app.conf"),
        ))
        .unwrap();
        // Note: no etc/app/app.conf written — it is missing.

        let new_md5 = md5_hex(b"version 2\n");
        let payload = vec![("etc/app/app.conf".to_string(), b"version 2\n".to_vec())];
        let control2 = control_with_conffiles("app", "2.0", &format!("{new_md5} etc/app/app.conf"));

        // Act
        let outcome = db
            .upgrade_with_policy(&control2, &payload, &dir, ConffilePolicy::Miss)
            .unwrap();

        // Assert — suppressed: not kept, dropped from metadata
        assert_eq!(outcome.suppressed, vec!["etc/app/app.conf".to_string()]);
        assert!(outcome.kept.is_empty());
        let pkg = db.get("app").unwrap();
        assert!(pkg.conffiles.is_empty());
        assert!(!pkg.files.contains(&"etc/app/app.conf".to_string()));
        assert!(!pkg.md5sums.iter().any(|(p, _)| p == "etc/app/app.conf"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
