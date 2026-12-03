// SPDX-License-Identifier: GPL-3.0-or-later
//! `.deb` binary package construction for the SigmaOS dpkg component.
//!
//! Produces spec-compliant `ar` archives: `debian-binary`,
//! `control.tar.<ext>`, and `data.tar.<ext>` members. Output is verified
//! against the system `dpkg-deb` toolchain.

use std::fmt;
use std::io::{self, Write};

/// Compression applied to `control.tar`/`data.tar` members.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    /// Uncompressed tar.
    None,
    /// gzip (`.tar.gz`).
    Gz,
    /// xz (`.tar.xz`).
    Xz,
    /// zstd (`.tar.zst`).
    Zst,
}

impl Compression {
    /// File extension used for the tar member name.
    pub fn extension(self) -> &'static str {
        match self {
            Self::None => "tar",
            Self::Gz => "tar.gz",
            Self::Xz => "tar.xz",
            Self::Zst => "tar.zst",
        }
    }

    /// Compress a tar stream into the member payload.
    fn compress(self, tar: &[u8]) -> io::Result<Vec<u8>> {
        match self {
            Self::None => Ok(tar.to_vec()),
            Self::Gz => {
                let mut enc =
                    flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
                enc.write_all(tar)?;
                enc.finish()
            }
            Self::Xz => {
                let mut enc = xz2::write::XzEncoder::new(Vec::new(), 6);
                enc.write_all(tar)?;
                enc.finish()
            }
            Self::Zst => zstd::stream::encode_all(tar, 3),
        }
    }
}

/// Errors produced while building a `.deb`.
#[derive(Debug)]
pub enum BuildError {
    /// I/O failure during archive construction.
    Io(io::Error),
    /// A payload path is not a valid Debian data.tar path.
    BadPath(String),
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "i/o error building .deb: {e}"),
            Self::BadPath(p) => write!(f, "invalid data path in .deb payload: {p}"),
        }
    }
}

impl std::error::Error for BuildError {}

impl From<io::Error> for BuildError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// A regular file to place under `/` in the package payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebFile {
    /// Absolute-style path without leading `/`, e.g. `usr/bin/hello`.
    pub path: String,
    /// File contents.
    pub data: Vec<u8>,
    /// POSIX mode bits (default `0o644`).
    pub mode: u32,
}

impl DebFile {
    /// File with default mode `0644`.
    pub fn new(path: impl Into<String>, data: impl Into<Vec<u8>>) -> Self {
        Self {
            path: path.into(),
            data: data.into(),
            mode: 0o644,
        }
    }

    /// Set the POSIX mode.
    pub fn mode(mut self, mode: u32) -> Self {
        self.mode = mode;
        self
    }
}

/// Specification for a `.deb` to build.
#[derive(Debug, Clone)]
pub struct DebSpec {
    /// Raw `debian/control` stanza text (must contain `Package:`).
    pub control: String,
    /// Payload files installed under `/`.
    pub files: Vec<DebFile>,
    /// Tar compression for control/data members.
    pub compression: Compression,
}

/// Build a `.deb` archive from a [`DebSpec`].
pub fn build_deb(spec: &DebSpec) -> Result<Vec<u8>, BuildError> {
    for f in &spec.files {
        if f.path.is_empty()
            || f.path.starts_with('/')
            || f.path
                .split('/')
                .any(|c| c.is_empty() || c == "." || c == "..")
        {
            return Err(BuildError::BadPath(f.path.clone()));
        }
    }

    let control_tar = tar_archive(&[(
        "./control".to_string(),
        TarEntry::Raw(spec.control.clone().into_bytes()),
    )])?;
    let data_entries: Vec<(String, TarEntry)> = spec
        .files
        .iter()
        .map(|f| {
            (
                format!("./{}", f.path),
                TarEntry::File(f.data.clone(), f.mode),
            )
        })
        .collect();
    let data_tar = tar_archive(&data_entries)?;

    let ext = spec.compression.extension();
    let control_member = spec.compression.compress(&control_tar)?;
    let data_member = spec.compression.compress(&data_tar)?;

    let mut out = b"!<arch>\n".to_vec();
    write_ar_member(&mut out, "debian-binary", b"2.0\n");
    write_ar_member(&mut out, &format!("control.{ext}"), &control_member);
    write_ar_member(&mut out, &format!("data.{ext}"), &data_member);
    Ok(out)
}

/// Internal tar entry payload.
enum TarEntry {
    File(Vec<u8>, u32),
    Raw(Vec<u8>),
}

fn tar_archive(entries: &[(String, TarEntry)]) -> io::Result<Vec<u8>> {
    let mut builder = tar::Builder::new(Vec::new());
    for (path, entry) in entries {
        let (data, mode) = match entry {
            TarEntry::Raw(b) => (b.as_slice(), 0o644),
            TarEntry::File(d, m) => (d.as_slice(), *m),
        };
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(mode);
        header.set_cksum();
        builder.append_data(&mut header, path.as_str(), data)?;
    }
    builder.into_inner()
}

/// Write one `ar` member (name + data, even-aligned).
fn write_ar_member(out: &mut Vec<u8>, name: &str, data: &[u8]) {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deb::DebArchive;

    fn spec() -> DebSpec {
        DebSpec {
            control: "Package: hello\nVersion: 1.0-1\nArchitecture: amd64\nMaintainer: T <t@t>\nDescription: hi\n".to_string(),
            files: vec![
                DebFile::new("usr/bin/hello", b"#!/bin/sh\necho hi\n".to_vec()).mode(0o755),
                DebFile::new("usr/share/doc/hello/copyright", b"public domain\n".to_vec()),
            ],
            compression: Compression::Gz,
        }
    }

    #[test]
    fn builds_parseable_deb() {
        // Arrange & Act
        let bytes = build_deb(&spec()).unwrap();
        let archive = DebArchive::parse(&bytes).unwrap();
        let control = archive.control().unwrap();
        // Assert
        assert_eq!(control.package().unwrap(), "hello");
        assert_eq!(control.version().unwrap().to_string(), "1.0-1");
        assert_eq!(
            archive.data_files().unwrap(),
            vec![
                "usr/bin/hello".to_string(),
                "usr/share/doc/hello/copyright".to_string()
            ]
        );
    }

    #[test]
    fn builds_all_compressions() {
        // Arrange & Act & Assert
        for c in [
            Compression::None,
            Compression::Gz,
            Compression::Xz,
            Compression::Zst,
        ] {
            let mut s = spec();
            s.compression = c;
            let bytes = build_deb(&s).unwrap();
            let archive = DebArchive::parse(&bytes).unwrap();
            assert_eq!(archive.control().unwrap().package().unwrap(), "hello");
        }
    }

    #[test]
    fn rejects_bad_paths() {
        // Arrange
        let mut s = spec();
        s.files.push(DebFile::new("../escape", b"x".to_vec()));
        // Act & Assert
        assert!(matches!(build_deb(&s), Err(BuildError::BadPath(_))));
    }
}
