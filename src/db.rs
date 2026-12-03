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
    pub state: InstallState,
}

/// In-memory dpkg status database.
#[derive(Debug, Clone, Default)]
pub struct StatusDb {
    packages: BTreeMap<String, InstalledPackage>,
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

    /// Install a package described by its control stanza.
    ///
    /// Fails fast when the package is already installed or any `Depends` /
    /// `Pre-Depends` entry is unsatisfied.
    pub fn install(&mut self, control: &Control) -> Result<(), DbError> {
        let name = control
            .package()
            .map_err(|e| DbError::InvalidPackage(e.to_string()))?
            .to_string();
        if self.get(&name).is_some() {
            return Err(DbError::AlreadyInstalled(name));
        }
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

        let record = InstalledPackage {
            name: name.clone(),
            version,
            architecture: control.get("Architecture").unwrap_or("all").to_string(),
            depends: depends.clone(),
            pre_depends: pre_depends.clone(),
            provides,
            state: InstallState::Installed,
        };

        // Verify all hard dependencies against the pre-insert state.
        for dep in depends.iter().chain(pre_depends.iter()) {
            if !self.satisfies(dep) {
                return Err(DbError::UnsatisfiedDependency(dep_display(dep)));
            }
        }

        self.packages.insert(name, record);
        Ok(())
    }

    /// Remove a package. Refuses when another installed package hard-depends
    /// on it, mirroring dpkg's reverse-dependency protection.
    pub fn remove(&mut self, name: &str) -> Result<InstalledPackage, DbError> {
        if self.get(name).is_none() {
            return Err(DbError::NotInstalled(name.to_string()));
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
        Ok(self.packages.remove(name).expect("checked above"))
    }

    /// Purge all state for a package entirely.
    pub fn purge(&mut self, name: &str) -> Result<(), DbError> {
        self.packages
            .remove(name)
            .map(|_| ())
            .ok_or_else(|| DbError::NotInstalled(name.to_string()))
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
}
