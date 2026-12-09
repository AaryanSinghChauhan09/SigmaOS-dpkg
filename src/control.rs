// SPDX-License-Identifier: GPL-3.0-or-later
//! Debian `debian/control` stanza parsing, version comparison, and dependency
//! relation parsing for the SigmaOS dpkg component.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;

/// Errors produced while parsing Debian control metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlError {
    /// A required field is missing from the stanza.
    MissingField(&'static str),
    /// A field value failed validation.
    InvalidField(&'static str, String),
    /// A dependency relation could not be parsed.
    BadDependency(String),
    /// A version string is not a valid Debian version.
    BadVersion(String),
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingField(k) => write!(f, "missing required control field: {k}"),
            Self::InvalidField(k, v) => write!(f, "invalid value for control field {k}: {v}"),
            Self::BadDependency(d) => write!(f, "cannot parse dependency: {d}"),
            Self::BadVersion(v) => write!(f, "invalid debian version: {v}"),
        }
    }
}

impl std::error::Error for ControlError {}

/// A parsed Debian version: `[epoch:]upstream[-revision]`.
///
/// Ordering follows Debian Policy §5.6.12: epoch compares numerically, the
/// upstream part compares alternating non-digit/digit runs, and the Debian
/// revision compares the same way. A missing revision sorts before any
/// present revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebianVersion {
    pub epoch: u64,
    pub upstream: String,
    pub revision: Option<String>,
}

impl DebianVersion {
    /// Parse a Debian version string.
    pub fn parse(s: &str) -> Result<Self, ControlError> {
        let bad = || ControlError::BadVersion(s.to_string());
        if s.is_empty()
            || s.starts_with('-')
            || s.contains(' ')
            || s.contains('\t')
            || s.contains('\n')
        {
            return Err(bad());
        }
        let (epoch, rest) = match s.split_once(':') {
            Some((e, r)) => {
                if e.is_empty() || !e.chars().all(|c| c.is_ascii_digit()) {
                    return Err(bad());
                }
                (e.parse::<u64>().map_err(|_| bad())?, r)
            }
            None => (0, s),
        };
        let (upstream, revision) = match rest.rsplit_once('-') {
            Some((u, r)) => (u, Some(r.to_string())),
            None => (rest, None),
        };
        if upstream.is_empty() {
            return Err(bad());
        }
        Ok(Self {
            epoch,
            upstream: upstream.to_string(),
            revision,
        })
    }
}

impl fmt::Display for DebianVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.epoch > 0 {
            write!(f, "{}:", self.epoch)?;
        }
        write!(f, "{}", self.upstream)?;
        if let Some(r) = &self.revision {
            write!(f, "-{r}")?;
        }
        Ok(())
    }
}

/// Order value for a non-digit, non-'~' byte per dpkg verrevcmp:
/// letters keep their byte value; all other characters sort after
/// letters (c + UCHAR_MAX + 1).
fn deb_char_order(c: u8) -> i32 {
    if c.is_ascii_alphabetic() {
        c as i32
    } else {
        c as i32 + 256
    }
}

/// Compare two upstream-version strings per Debian policy (§5.6.12):
/// `~` sorts before everything (including end-of-string), digits compare
/// numerically and sort before non-digits, non-digit runs compare bytewise.
fn compare_upstream(a: &str, b: &str) -> Ordering {
    let (mut ai, mut bi) = (0usize, 0usize);
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    loop {
        match (ai < ab.len(), bi < bb.len()) {
            (false, false) => return Ordering::Equal,
            // End-of-string sorts after '~' but before everything else.
            (false, true) => {
                return if bb[bi] == b'~' {
                    Ordering::Greater
                } else {
                    Ordering::Less
                }
            }
            (true, false) => {
                return if ab[ai] == b'~' {
                    Ordering::Less
                } else {
                    Ordering::Greater
                }
            }
            (true, true) => {}
        }
        let (ac, bc) = (ab[ai], bb[bi]);
        match (ac.is_ascii_digit(), bc.is_ascii_digit()) {
            (true, true) => {
                let (a_start, b_start) = (ai, bi);
                while ai < ab.len() && ab[ai].is_ascii_digit() {
                    ai += 1;
                }
                while bi < bb.len() && bb[bi].is_ascii_digit() {
                    bi += 1;
                }
                let a_trim = a[a_start..ai].trim_start_matches('0');
                let b_trim = b[b_start..bi].trim_start_matches('0');
                match a_trim
                    .len()
                    .cmp(&b_trim.len())
                    .then_with(|| a_trim.cmp(b_trim))
                {
                    Ordering::Equal => {}
                    ord => return ord,
                }
            }
            (true, false) => {
                // Digits sort before non-digits, except '~' which sorts first.
                return if bc == b'~' {
                    Ordering::Greater
                } else {
                    Ordering::Less
                };
            }
            (false, true) => {
                return if ac == b'~' {
                    Ordering::Less
                } else {
                    Ordering::Greater
                };
            }
            (false, false) => {
                // deb-version(7): letters sort by byte value, other
                // punctuation sorts AFTER letters (order = c + 256)
                let ord = match (ac == b'~', bc == b'~') {
                    (true, true) => Ordering::Equal,
                    (true, false) => Ordering::Less,
                    (false, true) => Ordering::Greater,
                    (false, false) => deb_char_order(ac).cmp(&deb_char_order(bc)),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
                ai += 1;
                bi += 1;
            }
        }
    }
}

impl Ord for DebianVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        self.epoch
            .cmp(&other.epoch)
            .then_with(|| compare_upstream(&self.upstream, &other.upstream))
            .then_with(|| {
                // Absent revision compares as "" with leading zeros
                // stripped — dpkg gives '1.0-0'=='1.0',
                // '1.0-0~x'<'1.0', '1.0-0a'>'1.0'.
                let ra = self.revision.as_deref().unwrap_or("");
                let rb = other.revision.as_deref().unwrap_or("");
                compare_upstream(ra.trim_start_matches('0'), rb.trim_start_matches('0'))
            })
    }
}

impl PartialOrd for DebianVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Version relation operators allowed in Debian dependency fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relation {
    StrictlyEarlier, // <<
    EarlierOrEqual,  // <=
    Equal,           // =
    GreaterOrEqual,  // >=
    StrictlyLater,   // >>
}

impl Relation {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "<<" => Some(Self::StrictlyEarlier),
            "<=" => Some(Self::EarlierOrEqual),
            "=" => Some(Self::Equal),
            ">=" => Some(Self::GreaterOrEqual),
            ">>" => Some(Self::StrictlyLater),
            _ => None,
        }
    }

    /// Test whether `candidate` satisfies this relation against `required`.
    pub fn satisfied_by(self, candidate: &DebianVersion, required: &DebianVersion) -> bool {
        match self {
            Self::StrictlyEarlier => candidate < required,
            Self::EarlierOrEqual => candidate <= required,
            Self::Equal => candidate == required,
            Self::GreaterOrEqual => candidate >= required,
            Self::StrictlyLater => candidate > required,
        }
    }
}

impl fmt::Display for Relation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::StrictlyEarlier => "<<",
            Self::EarlierOrEqual => "<=",
            Self::Equal => "=",
            Self::GreaterOrEqual => ">=",
            Self::StrictlyLater => ">>",
        })
    }
}

/// A single alternative within a dependency (e.g. `foo (>= 1.0)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepAlternative {
    pub name: String,
    pub relation: Option<(Relation, DebianVersion)>,
    /// Architecture restrictions, e.g. `[amd64 i386]`; empty means all arches.
    pub arches: Vec<String>,
    /// Build-profile restrictions `<...>`; preserved verbatim, ignored here.
    pub profiles: Option<String>,
}

impl fmt::Display for DepAlternative {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.name)?;
        if let Some((rel, ver)) = &self.relation {
            write!(f, " ({rel} {ver})")?;
        }
        if !self.arches.is_empty() {
            write!(f, " [{}]", self.arches.join(" "))?;
        }
        if let Some(p) = &self.profiles {
            write!(f, " <{p}>")?;
        }
        Ok(())
    }
}

impl fmt::Display for Dependency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, alt) in self.alternatives.iter().enumerate() {
            if i > 0 {
                write!(f, " | ")?;
            }
            write!(f, "{alt}")?;
        }
        Ok(())
    }
}

/// A comma-separated dependency entry: alternatives joined by `|`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    pub alternatives: Vec<DepAlternative>,
}

impl Dependency {
    /// Parse a dependency list such as `libc6 (>= 2.34) | musl, libfoo1`.
    pub fn parse_list(field: &str) -> Result<Vec<Self>, ControlError> {
        field
            .split(',')
            .map(|entry| Self::parse(entry.trim()))
            .collect()
    }

    /// Parse one dependency entry with `|`-separated alternatives.
    pub fn parse(entry: &str) -> Result<Self, ControlError> {
        let bad = || ControlError::BadDependency(entry.to_string());
        let mut alternatives = Vec::new();
        for alt in entry.split('|') {
            alternatives.push(Self::parse_alternative(alt.trim()).ok_or_else(bad)?);
        }
        if alternatives.is_empty() {
            return Err(bad());
        }
        Ok(Self { alternatives })
    }

    fn parse_alternative(alt: &str) -> Option<DepAlternative> {
        let mut rest = alt.trim();
        // Trailing qualifiers come after the name/version spec, in the order
        // `[arch...]` then `<profile...>`; strip them from the end inward.
        let mut arches = Vec::new();
        if let Some(without) = rest.strip_suffix(']') {
            if let Some(i) = without.rfind('[') {
                arches = without[i + 1..]
                    .split_whitespace()
                    .map(String::from)
                    .collect();
                rest = without[..i].trim_end();
            }
        }
        let mut profiles = None;
        if let Some(without) = rest.strip_suffix('>') {
            if let Some(i) = without.rfind('<') {
                profiles = Some(without[i + 1..].to_string());
                rest = without[..i].trim_end();
            }
        }
        // Name ends at the first whitespace or '(' (version relation).
        let name_end = rest
            .find(|c: char| c.is_whitespace() || c == '(')
            .unwrap_or(rest.len());
        let name = rest[..name_end].trim();
        if name.is_empty() {
            return None;
        }
        let relation = match rest[name_end..].trim() {
            "" => None,
            spec => {
                // Debian syntax wraps the relation: "(>= 1.0)"; tolerate bare form.
                let inner = spec
                    .strip_prefix('(')
                    .and_then(|r| r.strip_suffix(')'))
                    .unwrap_or(spec);
                let (op, version_str) = inner
                    .split_once(char::is_whitespace)
                    .map(|(o, v)| (o, v.trim()))
                    .unwrap_or((inner, ""));
                let relation = Relation::parse(op)?;
                if version_str.is_empty() {
                    return None;
                }
                Some((relation, DebianVersion::parse(version_str).ok()?))
            }
        };
        Some(DepAlternative {
            name: name.to_string(),
            relation,
            arches,
            profiles,
        })
    }
}

/// Parsed `debian/control` binary-package stanza.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Control {
    pub fields: BTreeMap<String, String>,
}

impl Control {
    /// Parse a Debian control file (possibly multi-paragraph; first stanza
    /// with a `Package` field wins for binary control use).
    pub fn parse(text: &str) -> Result<Self, ControlError> {
        let mut fields: BTreeMap<String, String> = BTreeMap::new();
        let mut current_key: Option<String> = None;
        for raw_line in text.lines() {
            if raw_line.is_empty() {
                // Paragraph break: stop after first complete stanza that has Package.
                if fields.contains_key("Package") {
                    break;
                }
                fields.clear();
                current_key = None;
                continue;
            }
            if raw_line.starts_with(' ') || raw_line.starts_with('\t') {
                // Continuation line: unfold into previous field.
                if let Some(key) = &current_key {
                    let cont = raw_line.trim_start();
                    if let Some(existing) = fields.get_mut(key) {
                        if !existing.is_empty() {
                            existing.push(' ');
                        }
                        existing.push_str(cont);
                    }
                }
                continue;
            }
            let Some((key, value)) = raw_line.split_once(':') else {
                continue;
            };
            let key = key.trim().to_string();
            if key.is_empty() {
                continue;
            }
            fields.insert(key.clone(), value.trim().to_string());
            current_key = Some(key);
        }
        if !fields.contains_key("Package") {
            return Err(ControlError::MissingField("Package"));
        }
        Ok(Self { fields })
    }

    /// Parse every stanza in a multi-paragraph control file (e.g. the dpkg
    /// status database). Stanzas without a `Package` field are skipped.
    pub fn parse_all(text: &str) -> Vec<Self> {
        let mut out = Vec::new();
        let mut stanza = String::new();
        for line in text.lines() {
            if line.trim().is_empty() {
                if !stanza.trim().is_empty() {
                    if let Ok(c) = Self::parse(&stanza) {
                        out.push(c);
                    }
                    stanza.clear();
                }
            } else {
                stanza.push_str(line);
                stanza.push('\n');
            }
        }
        if !stanza.trim().is_empty() {
            if let Ok(c) = Self::parse(&stanza) {
                out.push(c);
            }
        }
        out
    }

    /// Convenience accessor for a field.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.fields.get(key).map(String::as_str)
    }

    /// Required field accessor.
    pub fn require(&self, key: &'static str) -> Result<&str, ControlError> {
        self.get(key).ok_or(ControlError::MissingField(key))
    }

    pub fn package(&self) -> Result<&str, ControlError> {
        self.require("Package")
    }

    pub fn version(&self) -> Result<DebianVersion, ControlError> {
        DebianVersion::parse(self.require("Version")?)
    }

    /// Parse a dependency field (`Depends`, `Pre-Depends`, ...).
    pub fn dependencies(&self, field: &str) -> Result<Vec<Dependency>, ControlError> {
        match self.get(field) {
            Some(v) if !v.is_empty() => Dependency::parse_list(v),
            _ => Ok(Vec::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_version_with_epoch_revision() {
        // Arrange & Act
        let v = DebianVersion::parse("2:1.0~rc1-3+b1").unwrap();
        // Assert
        assert_eq!(v.epoch, 2);
        assert_eq!(v.upstream, "1.0~rc1");
        assert_eq!(v.revision.as_deref(), Some("3+b1"));
        assert_eq!(v.to_string(), "2:1.0~rc1-3+b1");
    }

    #[test]
    fn version_ordering_follows_debian_policy() {
        // Arrange
        let cases = [
            ("1.0", "1.0", Ordering::Equal),
            ("1.0", "1.1", Ordering::Less),
            ("1.10", "1.9", Ordering::Greater),
            ("1.0~beta", "1.0", Ordering::Less),
            ("1.0-1", "1.0", Ordering::Greater),
            ("1:1.0", "2.0", Ordering::Greater),
            ("0:1.0", "1:0.1", Ordering::Less),
            // punctuation sorts after letters per verrevcmp order()
            ("1.0+dfsg", "1.0a", Ordering::Greater),
            ("1.0_a", "1.0z", Ordering::Greater),
        ];
        for (a, b, expected) in cases {
            // Act & Assert
            assert_eq!(
                DebianVersion::parse(a)
                    .unwrap()
                    .cmp(&DebianVersion::parse(b).unwrap()),
                expected,
                "{a} vs {b}"
            );
        }
    }

    #[test]
    fn parses_simple_dependency() {
        // Arrange & Act
        let deps = Dependency::parse_list("libc6 (>= 2.34), libfoo1").unwrap();
        // Assert
        assert_eq!(deps.len(), 2);
        assert_eq!(deps[0].alternatives[0].name, "libc6");
        assert_eq!(
            deps[0].alternatives[0].relation,
            Some((
                Relation::GreaterOrEqual,
                DebianVersion::parse("2.34").unwrap()
            ))
        );
        assert_eq!(deps[1].alternatives[0].name, "libfoo1");
        assert_eq!(deps[1].alternatives[0].relation, None);
    }

    #[test]
    fn parses_alternatives_and_arch_restrictions() {
        // Arrange & Act
        let deps = Dependency::parse_list("foo (<< 2.0) | bar [amd64 i386], baz").unwrap();
        // Assert
        assert_eq!(deps[0].alternatives.len(), 2);
        assert_eq!(deps[0].alternatives[0].name, "foo");
        assert_eq!(deps[0].alternatives[1].name, "bar");
        assert_eq!(deps[0].alternatives[1].arches, vec!["amd64", "i386"]);
        assert_eq!(deps[1].alternatives[0].name, "baz");
    }

    #[test]
    fn relation_satisfaction() {
        // Arrange
        let req = DebianVersion::parse("1.0").unwrap();
        let cand = DebianVersion::parse("1.2").unwrap();
        // Act & Assert
        assert!(Relation::GreaterOrEqual.satisfied_by(&cand, &req));
        assert!(!Relation::StrictlyEarlier.satisfied_by(&cand, &req));
        assert!(Relation::Equal.satisfied_by(&req, &req));
    }

    #[test]
    fn parses_control_stanza_with_continuation() {
        // Arrange
        let text = concat!(
            "Package: hello\n",
            "Version: 1.0-1\n",
            "Architecture: amd64\n",
            "Depends: libc6 (>= 2.34),\n",
            " libfoo1\n",
            "Description: test package\n",
        );
        // Act
        let ctrl = Control::parse(text).unwrap();
        // Assert
        assert_eq!(ctrl.package().unwrap(), "hello");
        assert_eq!(ctrl.version().unwrap().to_string(), "1.0-1");
        assert_eq!(ctrl.get("Depends").unwrap(), "libc6 (>= 2.34), libfoo1");
    }

    #[test]
    fn control_requires_package_field() {
        // Arrange & Act & Assert
        assert!(matches!(
            Control::parse("Version: 1.0\n"),
            Err(ControlError::MissingField("Package"))
        ));
    }

    #[test]
    fn rejects_bad_version() {
        // Arrange & Act & Assert
        assert!(DebianVersion::parse("").is_err());
        assert!(DebianVersion::parse("-1.0").is_err());
        assert!(DebianVersion::parse("1.0:2:3").is_err());
    }
}
