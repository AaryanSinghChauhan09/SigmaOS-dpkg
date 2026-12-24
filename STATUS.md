# SigmaOS-dpkg — Status, Connections & AI Agent Development Rules

> **Last Inspected:** 2026-12-08 | **Component ID:** `sigmaos-dpkg` | **License:** `GPL-3.0-or-later`

## 1. Current Working Status

- **Description:** `dpkg`-compatible Debian package manager core for SigmaOS — `.deb` ar
- **Working State:** **Implemented & Tested**
- **Component Metadata:** Name `SigmaOS-dpkg` · Version `0.2.0` · Kind `package_manager` · Category `Package Management`
- **Declared Maturity:** `Unspecified` | **Active Registry (`COMPONENTS-ACTIVE.toml`):** No
- **Test Evidence:** 1 dedicated test file(s) under tests/
- **Next Milestone:** Tracked under `## What's next` below
- **Primary Language & Build:** `Rust` (`Cargo.toml`)
- **Codebase Footprint:** 13 source file(s), 4926 non-empty LOC, 1 dedicated test file(s), Unit/Inline Tests: Yes
- **Rust Safety Guard:** Yes (`#![forbid(unsafe_code)]` present)
- **Cargo Crates:** `flate2`, `md-5`, `tar`, `xz2`, `zstd`
- **CI Workflows:** `ci.yml`
- **Git State:** Branch `main` · Remote `https://github.com/AaryanSinghChauhan09/SigmaOS-dpkg.git` · Last Commit: `2da9ec6 (2026-12-07) ci: add least-privilege permissions (contents: read)` · Dirty Paths: 2

## 2. Connection Status (SigmaOS Fleet Interconnectivity)

- **Provides:** sigmaos-dpkg
- **Consolidation / Suite Status:** Consolidated into suite `apt` (`SigmaOS-daemon-apt`)
- **Fleet Control Plane (`SigmaOS`):** `tools-sigmaos.sh` Present · `AGENTS.md` Present · `COMPONENTS.toml` Registered
- **GitHub Wiki Staging (`wiki/`):** Present (WARNING: contains unreplaced `$comp` placeholder)
- **Reverse Dependents (1):** `SigmaOS-deb-to-pkg`
- **Declared Dependencies (0, 0 unresolved):**
- None declared (`depends_on = []`).

## 3. AI Agent Rules for Future Development

### 3.1 Core SigmaOS Engineering Rules (Mandatory)

- **No Demo & No Stub:** Every scaffold or placeholder must be upgraded to real, tested, production-ready code. Never leave `todo!()`, `unimplemented!()`, or dummy outputs.
- **SigmaOS Identity Only:** Shipped code, comments, UI strings, and docs must carry SigmaOS identity only — never reference upstream/external project names in shipped code or UI.
- **Verification Gate:** Before marking any change done:
  - Enforce `#![forbid(unsafe_code)]` in crate root (`src/lib.rs` / `src/main.rs`).
  - Run `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo build`, and `cargo test`.
- **Testing Standard (AAA + FIRST):** Write Fast, Isolated, Repeatable, Self-Validating, Timely tests using Arrange-Act-Assert, including deterministic failure-path tests.
- **Security & Git Hygiene:** Single `main` branch (feature branches only for tested work, merged after tests pass). Never commit secrets/keys/tokens; use env vars or SigmaOS secret manager. Maintain `GPL-3.0-or-later` licensing and SOLID/DRY/KISS/YAGNI principles.
- **Registry Sync:** Keep `COMPONENT.toml` truthful and run `make verify` in `SigmaOS` when changing `[contract]` `provides` or `depends_on`.

### 3.2 Domain-Specific Rules (Package Management, Build Systems & ISO/Installer)

Architectural and reliability patterns inspired by mature open-source components in this domain:

- **Comparable Open-Source Inspirations:** pacman & libalpm (atomic package transactions & lockfiles); Nix & Cargo (reproducible, content-addressed build graphs); archiso & Calamares (live-ISO pipelines & defensive installers).

- Guard all destructive disk/package operations behind explicit `--dry-run` / confirmation checks and transaction lockfiles.
- Verify cryptographic signatures/checksums before extracting or installing artifacts; fail closed on mismatch.
- Keep builds reproducible and chroot-clean without relying on host-mutable global state.
- Validate shell pipelines with `bash -n`, `set -euo pipefail`, and QEMU/container smoke tests where applicable.

## 4. Future Development Plan (Open-Source Inspired Roadmap)

### 4.1 Immediate Actions (Stabilize & Verify)

- [ ] Replace `$comp` template placeholders in `wiki/` and sync to the SigmaOS GitHub Wiki.

### 4.2 Architecture & Feature Roadmap (Package Management, Build Systems & ISO/Installer)

1. Implement atomic, lockfile-guarded transactions with pre/post-transaction hooks and rollback snapshots (pacman/Nix pattern).
2. Enforce cryptographic signature + SHA-256/BLAKE3 manifest verification across all build and install pipelines.
3. Wire reproducible chroot/container builds and QEMU boot/install smoke tests into CI.

### 4.3 Debian-Track Readiness (Debian/Mint-style stability)

This component is the SigmaOS analogue of Debian `dpkg`. For Debian-like stability on installed systems:

1. **Signed publish** — `.deb` packages built by `scripts/build-deb.sh` must be ingested into the `trixie-sigmaos` reprepro suite via `SigmaOS-pkgs-deb/scripts/publish-deb.sh`, signed with a maintainer-held GPG signing key (`SIGMAOS_DEB_SIGN_KEY` from CI secrets, never committed).
2. **Repo hosting** — the suite served over HTTPS and referenced via `SIGMAOS_DEB_REPO_URL` when building the Debian live image.
3. **Installed-system verification** — `apt install sigmaos-dpkg` on a clean trixie system; `piuparts` install/upgrade and `autopkgtest` smoke (`--help`, exit codes) green in CI.
4. **Parity upkeep** — differential tests vs Debian `dpkg` current as Debian point releases land; bump `COMPONENT.toml` `next_milestone` when a gate flips.

### 4.4 Maintenance & R&D (Debian-like stability)

- Track `dpkg` upstream stable releases (Debian `stable`/point releases) and backport behavior fixes where compatible with SigmaOS identity.
- Maintain a compatibility matrix: every `dpkg` subcommand/flag SigmaOS supports vs. Debian reference, with exit-code/stderr fidelity notes.
- Regression watch: run the component test suite on every Debian point release in CI; record results in `wiki/Regression-matrix.md`.
- Research: reproducible `.deb` builds (SOURCE_DATE_EPOCH, deterministic ar members, gzip -n) for bit-identical packages across rebuilds.

<!-- sigmaos-whats-next:begin -->

## What's next

- **Declared maturity:** `Implemented`
- **Test evidence:** GitHub Actions CI workflow present (.github/workflows)
- Harden edge cases, extend differential tests against the reference behavior, and wire the component into the ISO image / dependent suites.
- Agent entry points: `AGENTS.md` (rules), `STATUS.md` (current state + fleet connections), `COMPONENT.toml` (contract), `wiki/` (full docs).

<!-- sigmaos-whats-next:end -->
