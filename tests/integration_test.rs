use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_status_dir() -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("sigmaos_dpkg_cli_{nanos}"));
    fs::create_dir_all(&dir).expect("create temp dpkg dir");
    dir
}

#[test]
fn cli_status_file_list_and_divert_roundtrip() {
    // Arrange
    let dir = temp_status_dir();
    let status_file = dir.join("status");
    let bin = env!("CARGO_BIN_EXE_sigmaos-dpkg");

    // Act
    let status_out = Command::new(bin)
        .arg("status-file")
        .env("SIGMAOS_DPKG_STATUS", &status_file)
        .output()
        .expect("run status-file");
    let list_out = Command::new(bin)
        .arg("list")
        .env("SIGMAOS_DPKG_STATUS", &status_file)
        .output()
        .expect("run list");
    let divert_add = Command::new(bin)
        .args([
            "divert",
            "add",
            "--local",
            "--divert",
            "/usr/bin/sh.distrib",
            "/usr/bin/sh",
        ])
        .env("SIGMAOS_DPKG_STATUS", &status_file)
        .output()
        .expect("run divert add");
    let divert_true = Command::new(bin)
        .args(["divert", "truename", "/usr/bin/sh"])
        .env("SIGMAOS_DPKG_STATUS", &status_file)
        .output()
        .expect("run divert truename");
    let _ = fs::remove_dir_all(&dir);

    // Assert
    assert!(status_out.status.success());
    assert!(String::from_utf8_lossy(&status_out.stdout)
        .trim()
        .ends_with("status"));
    assert!(list_out.status.success());
    assert!(divert_add.status.success());
    assert!(divert_true.status.success());
    assert_eq!(
        String::from_utf8_lossy(&divert_true.stdout).trim(),
        "/usr/bin/sh.distrib"
    );
}

#[test]
fn cli_rejects_unknown_command_and_missing_package_info() {
    // Arrange
    let dir = temp_status_dir();
    let status_file = dir.join("status");
    let bin = env!("CARGO_BIN_EXE_sigmaos-dpkg");

    // Act
    let bad_cmd = Command::new(bin)
        .arg("bogus-cmd")
        .env("SIGMAOS_DPKG_STATUS", &status_file)
        .output()
        .expect("run bogus");
    let missing_info = Command::new(bin)
        .args(["info", "nonexistent-pkg"])
        .env("SIGMAOS_DPKG_STATUS", &status_file)
        .output()
        .expect("run info");
    let _ = fs::remove_dir_all(&dir);

    // Assert
    assert!(!bad_cmd.status.success());
    assert!(!missing_info.status.success());
}
