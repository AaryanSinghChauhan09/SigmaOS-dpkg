// SPDX-License-Identifier: GPL-3.0-or-later
//! `.deb` binary package archive parsing for the SigmaOS dpkg component.
//!
//! A `.deb` is an `ar` archive containing `debian-binary`, `control.tar.*`,
//! and `data.tar.*` members. This module reads the archive, decompresses the
//! control tarball (gzip, xz, or zstd), and extracts the `control` stanza.

use std::fmt;
use std::io::Read;

use crate::control::{Control, ControlError};

const AR_MAGIC: &[u8; 8] = b"!<arch>\n";
const AR_HEADER_LEN: usize = 60;

/// Errors produced while reading a `.deb` archive.
#[derive(Debug)]
pub enum DebError {
    /// Input is not a valid `ar` archive.
    NotArArchive,
    /// Archive structure is truncated or malformed.
    MalformedArchive(String),
    /// A required archive member is absent.
    MissingMember(&'static str),
    /// Member uses an unsupported compression or encoding.
    UnsupportedCompression(String),
    /// I/O failure while decoding a member.
    Io(std::io::Error),
    /// Control stanza parsing failed.
    Control(ControlError),
}

impl fmt::Display for DebError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotArArchive => write!(f, "not an ar archive"),
            Self::MalformedArchive(m) => write!(f, "malformed ar archive: {m}"),
            Self::MissingMember(m) => write!(f, "missing required archive member: {m}"),
            Self::UnsupportedCompression(c) => write!(f, "unsupported compression: {c}"),
            Self::Io(e) => write!(f, "i/o error: {e}"),
            Self::Control(e) => write!(f, "control parse error: {e}"),
        }
    }
}

impl std::error::Error for DebError {}

impl From<std::io::Error> for DebError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<ControlError> for DebError {
    fn from(e: ControlError) -> Self {
        Self::Control(e)
    }
}

/// A single member of a parsed `.deb` archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebMember {
    pub name: String,
    pub data: Vec<u8>,
}

/// Parsed `.deb` archive with named members.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DebArchive {
    pub members: Vec<DebMember>,
}

impl DebArchive {
    /// Parse an `ar` archive into named members, resolving GNU long-name
    /// tables and BSD `#1/` extended names.
    pub fn parse(bytes: &[u8]) -> Result<Self, DebError> {
        if bytes.len() < AR_MAGIC.len() || &bytes[..AR_MAGIC.len()] != AR_MAGIC {
            return Err(DebError::NotArArchive);
        }
        let mut offset = AR_MAGIC.len();
        let mut members = Vec::new();
        // GNU long-name table (member "//"): names separated by '\n',
        // referenced by "/<byte-offset>" member names.
        let mut long_table = String::new();

        while offset < bytes.len() {
            if offset + AR_HEADER_LEN > bytes.len() {
                return Err(DebError::MalformedArchive("truncated member header".into()));
            }
            let header = &bytes[offset..offset + AR_HEADER_LEN];
            if header[58..] != *b"`\n" {
                return Err(DebError::MalformedArchive("bad member magic".into()));
            }
            let raw_name = std::str::from_utf8(&header[0..16])
                .map_err(|_| DebError::MalformedArchive("non-utf8 member name".into()))?;
            let size_field = std::str::from_utf8(&header[48..58])
                .map_err(|_| DebError::MalformedArchive("non-utf8 size field".into()))?;
            let size: usize = size_field.trim().parse().map_err(|_| {
                DebError::MalformedArchive(format!("bad size field: {size_field:?}"))
            })?;

            let data_start = offset + AR_HEADER_LEN;
            let data_end = data_start
                .checked_add(size)
                .ok_or_else(|| DebError::MalformedArchive("member size overflow".into()))?;
            if data_end > bytes.len() {
                return Err(DebError::MalformedArchive("member data truncated".into()));
            }
            let mut data = bytes[data_start..data_end].to_vec();

            // BSD-style extended name: "#1/<len>" — name is prefix of data.
            let raw_trimmed = raw_name.trim_end();
            let is_table = raw_trimmed == "//";
            let mut name = if is_table {
                String::new()
            } else if let Some(rest) = raw_trimmed.strip_prefix("#1/") {
                let name_len: usize = rest
                    .trim()
                    .parse()
                    .map_err(|_| DebError::MalformedArchive("bad #1 name length".into()))?;
                if name_len > data.len() {
                    return Err(DebError::MalformedArchive(
                        "#1 name longer than data".into(),
                    ));
                }
                let n = String::from_utf8_lossy(&data[..name_len])
                    .trim_end_matches('\0')
                    .to_string();
                data = data[name_len..].to_vec();
                n
            } else {
                resolve_name(raw_trimmed, &long_table)
            };

            if is_table {
                long_table = String::from_utf8_lossy(&data).to_string();
                name.clear();
            }

            if !name.is_empty() {
                members.push(DebMember { name, data });
            }

            // Members are padded to even offsets.
            offset = data_end + (size & 1);
        }
        Ok(Self { members })
    }

    /// Find a member by exact name.
    pub fn member(&self, name: &str) -> Option<&DebMember> {
        self.members.iter().find(|m| m.name == name)
    }

    /// Locate the `control.tar.*` member name.
    pub fn control_tar_name(&self) -> Option<&str> {
        self.members
            .iter()
            .map(|m| m.name.as_str())
            .find(|n| n.starts_with("control.tar"))
    }

    /// Locate the `data.tar.*` member name.
    pub fn data_tar_name(&self) -> Option<&str> {
        self.members
            .iter()
            .map(|m| m.name.as_str())
            .find(|n| n.starts_with("data.tar"))
    }

    /// Decompress an `ar` member's payload to raw tar bytes, selected by
    /// member name (e.g. the value of [`Self::control_tar_name`] or
    /// [`Self::data_tar_name`]). Other members are decompressed by suffix
    /// too (`debian-binary` passes through unchanged only when named `*.tar`).
    pub fn member_tar_bytes(&self, member_name: &str) -> Result<Vec<u8>, DebError> {
        let member = self
            .member(member_name)
            .ok_or(DebError::MissingMember("member"))?;
        decompress(&member.data, member_name)
    }

    /// Decompressed `control.tar.*` bytes (full tar stream, all entry types).
    pub fn control_tar_bytes(&self) -> Result<Vec<u8>, DebError> {
        let name = self
            .control_tar_name()
            .ok_or(DebError::MissingMember("control.tar"))?;
        self.member_tar_bytes(name)
    }

    /// Decompressed `data.tar.*` bytes (full tar stream, all entry types).
    pub fn data_tar_bytes(&self) -> Result<Vec<u8>, DebError> {
        let name = self
            .data_tar_name()
            .ok_or(DebError::MissingMember("data.tar"))?;
        self.member_tar_bytes(name)
    }

    /// Decompress the control tarball and return the parsed `control` stanza.
    pub fn control(&self) -> Result<Control, DebError> {
        let name = self
            .control_tar_name()
            .ok_or(DebError::MissingMember("control.tar"))?;
        let member = self
            .member(name)
            .ok_or(DebError::MissingMember("control.tar"))?;
        let tar_bytes = decompress(&member.data, name)?;
        let control_text = extract_tar_member(&tar_bytes, "control")?;
        Ok(Control::parse(&control_text)?)
    }

    /// List the file paths contained in `data.tar.*` (payload contents).
    pub fn data_files(&self) -> Result<Vec<String>, DebError> {
        Ok(self
            .data_payload()?
            .into_iter()
            .map(|(p, _, _)| p)
            .collect())
    }

    /// Extract `(path, contents, mode)` triples for every regular file in
    /// `data.tar.*`. Paths have the leading `./` stripped; mode is the
    /// POSIX permission bits from the tar header.
    pub fn data_payload(&self) -> Result<Vec<(String, Vec<u8>, u32)>, DebError> {
        self.tar_payload(self.data_tar_name())
    }

    /// Extract `(path, contents, mode)` triples for every regular file in
    /// `control.tar.*` — the `control` stanza plus maintainer scripts
    /// (`preinst`, `postinst`, `prerm`, `postrm`), triggers, and metadata.
    pub fn control_payload(&self) -> Result<Vec<(String, Vec<u8>, u32)>, DebError> {
        self.tar_payload(self.control_tar_name())
    }

    /// Shared tar member walker for `data.tar.*`/`control.tar.*`.
    fn tar_payload(&self, tar_name: Option<&str>) -> Result<Vec<(String, Vec<u8>, u32)>, DebError> {
        let name = tar_name.ok_or(DebError::MissingMember("tar"))?;
        let member = self.member(name).ok_or(DebError::MissingMember("tar"))?;
        let tar_bytes = decompress(&member.data, name)?;
        let mut archive = tar::Archive::new(&tar_bytes[..]);
        let mut out = Vec::new();
        for entry in archive.entries().map_err(DebError::Io)? {
            let mut entry = entry.map_err(DebError::Io)?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let path = entry
                .path()
                .map_err(DebError::Io)?
                .to_string_lossy()
                .trim_start_matches("./")
                .to_string();
            let mode = entry.header().mode().unwrap_or(0o644);
            let mut buf = Vec::new();
            entry.read_to_end(&mut buf).map_err(DebError::Io)?;
            out.push((path, buf, mode));
        }
        Ok(out)
    }
}

/// Resolve a raw `ar` member name. GNU long names are stored in the `//`
/// table as `name/\n` entries and referenced by `/<byte-offset>`; the offset
/// points at the first character of the name inside the table.
fn resolve_name(raw: &str, long_table: &str) -> String {
    let name = raw.strip_suffix('/').unwrap_or(raw);
    if let Some(off) = name.strip_prefix('/') {
        if let Ok(idx) = off.parse::<usize>() {
            // The table stores "name/\n" records; offset points at a record start.
            if idx < long_table.len() {
                if let Some(end) = long_table[idx..].find('/') {
                    return long_table[idx..idx + end].to_string();
                }
            }
        }
        return name.to_string();
    }
    name.to_string()
}

/// Decompress `control.tar.*`/`data.tar.*` payloads by suffix.
fn decompress(data: &[u8], name: &str) -> Result<Vec<u8>, DebError> {
    if name.ends_with(".gz") || name.ends_with(".tgz") {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(data)
            .read_to_end(&mut out)
            .map_err(DebError::Io)?;
        Ok(out)
    } else if name.ends_with(".xz") {
        let mut out = Vec::new();
        xz2::read::XzDecoder::new(data)
            .read_to_end(&mut out)
            .map_err(DebError::Io)?;
        Ok(out)
    } else if name.ends_with(".zst") {
        zstd::stream::decode_all(data).map_err(DebError::Io)
    } else if name.ends_with(".tar") {
        Ok(data.to_vec())
    } else {
        Err(DebError::UnsupportedCompression(name.to_string()))
    }
}

/// Extract a single regular file from an uncompressed tar stream.
fn extract_tar_member(tar: &[u8], wanted: &str) -> Result<String, DebError> {
    let mut archive = tar::Archive::new(tar);
    for entry in archive.entries().map_err(DebError::Io)? {
        let mut entry = entry.map_err(DebError::Io)?;
        let path = entry.path().map_err(DebError::Io)?;
        let normalized = path.to_string_lossy().trim_start_matches("./").to_string();
        if normalized == wanted {
            let mut buf = Vec::new();
            entry.read_to_end(&mut buf).map_err(DebError::Io)?;
            return String::from_utf8(buf)
                .map_err(|_| DebError::MalformedArchive("control file is not utf-8".into()));
        }
    }
    Err(DebError::MissingMember("control"))
}

/// Convenience: parse a `.deb` and return its control stanza in one call.
pub fn read_control(bytes: &[u8]) -> Result<Control, DebError> {
    DebArchive::parse(bytes)?.control()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal `ar` archive member.
    fn ar_member(name: &str, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(format!("{:<16}", name).as_bytes());
        out.extend_from_slice(b"0           "); // mtime
        out.extend_from_slice(b"0     "); // uid
        out.extend_from_slice(b"0     "); // gid
        out.extend_from_slice(b"100644  "); // mode
        out.extend_from_slice(format!("{:<10}", data.len()).as_bytes());
        out.extend_from_slice(b"`\n");
        out.extend_from_slice(data);
        if data.len() % 2 == 1 {
            out.push(0);
        }
        out
    }

    /// Build an uncompressed tar containing a single file.
    fn tar_with_file(path: &str, contents: &str) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, path, contents.as_bytes())
            .unwrap();
        builder.into_inner().unwrap()
    }

    fn sample_deb() -> Vec<u8> {
        let control_tar = tar_with_file(
            "./control",
            "Package: hello\nVersion: 1.0-1\nArchitecture: amd64\nMaintainer: A <a@b.c>\nDepends: libc6 (>= 2.34)\nDescription: hi\n",
        );
        let data_tar = tar_with_file("./usr/bin/hello", "#!/bin/sh\n");
        let mut deb = AR_MAGIC.to_vec();
        deb.extend(ar_member("debian-binary", b"2.0\n"));
        // gzip-compress control.tar for realism
        use std::io::Write;
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(&control_tar).unwrap();
        let control_gz = enc.finish().unwrap();
        deb.extend(ar_member("control.tar.gz", &control_gz));
        deb.extend(ar_member("data.tar", &data_tar));
        deb
    }

    #[test]
    fn parses_deb_control_stanza() {
        // Arrange
        let deb = sample_deb();
        // Act
        let archive = DebArchive::parse(&deb).unwrap();
        let ctrl = archive.control().unwrap();
        // Assert
        assert_eq!(ctrl.package().unwrap(), "hello");
        assert_eq!(ctrl.version().unwrap().to_string(), "1.0-1");
        assert_eq!(archive.data_files().unwrap(), vec!["usr/bin/hello"]);
    }

    #[test]
    fn rejects_non_ar_input() {
        // Arrange & Act & Assert
        assert!(matches!(
            DebArchive::parse(b"not a deb"),
            Err(DebError::NotArArchive)
        ));
    }

    #[test]
    fn control_tar_bytes_returns_decompressed_tar() {
        // Arrange
        let archive = DebArchive::parse(&sample_deb()).unwrap();

        // Act
        let tar = archive.control_tar_bytes().unwrap();

        // Assert — full tar stream containing the control stanza file
        let text = extract_tar_member(&tar, "control").unwrap();
        assert!(text.contains("Package: hello"));
    }

    #[test]
    fn data_tar_bytes_returns_decompressed_tar() {
        // Arrange
        let archive = DebArchive::parse(&sample_deb()).unwrap();

        // Act
        let tar = archive.data_tar_bytes().unwrap();

        // Assert
        assert_eq!(archive.data_files().unwrap(), vec!["usr/bin/hello"]);
        let _ = tar; // data.tar was stored uncompressed; bytes are the tar itself
        assert!(tar.len() > 512);
    }

    #[test]
    fn member_tar_bytes_selects_by_name() {
        // Arrange
        let archive = DebArchive::parse(&sample_deb()).unwrap();

        // Act
        let tar = archive.member_tar_bytes("data.tar").unwrap();

        // Assert
        assert!(tar.len() > 512);
    }

    #[test]
    fn member_tar_bytes_rejects_unknown_and_unsupported() {
        // Arrange
        let archive = DebArchive::parse(&sample_deb()).unwrap();

        // Act & Assert — unknown member
        assert!(matches!(
            archive.member_tar_bytes("nope.tar"),
            Err(DebError::MissingMember(_))
        ));
        // debian-binary has no compression suffix → unsupported
        assert!(matches!(
            archive.member_tar_bytes("debian-binary"),
            Err(DebError::UnsupportedCompression(_))
        ));
    }

    #[test]
    fn read_control_roundtrip() {
        // Arrange & Act & Assert
        let ctrl = read_control(&sample_deb()).unwrap();
        assert_eq!(ctrl.get("Architecture"), Some("amd64"));
    }
}
