use sigmaos_dpkg::{build_deb, Compression, DebFile, DebSpec};
fn main() {
    let spec = DebSpec {
        control: "Package: hello\nVersion: 1.0-1\nArchitecture: amd64\nMaintainer: T <t@t>\nDescription: hi\n".to_string(),
        files: vec![DebFile::new("usr/bin/hello", b"#!/bin/sh\n".to_vec()).mode(0o755)],
        compression: Compression::Gz,
    };
    let bytes = build_deb(&spec).unwrap();
    std::fs::write("/tmp/test.deb", &bytes).unwrap();
    println!("wrote {} bytes", bytes.len());
}
