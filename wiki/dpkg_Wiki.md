# SigmaOS-dpkg Component Wiki

DPKG database, control file parsing, .deb archive handling, and package transaction execution

## Component contract

- **Maturity:** beta

## Engineering principles

SigmaOS components follow fleet-wide rules: single responsibility,
fail-fast errors, secure defaults, SOLID/GRASP, DRY/KISS/YAGNI,
AAA + FIRST testing, SigmaOS identity only, GPL-3.0-or-later, and
`#![forbid(unsafe_code)]` outside kernel/driver modules.

## Development & verification

- Run the build/test/lint gates documented in `AGENTS.md` and `README.md`
  before committing (e.g. `cargo build`, `cargo test`,
  `cargo clippy -- -D warnings`, `cargo fmt --check` for Rust crates).
- Agents must read `.agents/skills/sigmaos-dpkg-maintenance/SKILL.md` before changing code, tests, manifests, or docs.

## Debian-Track Readiness (Debian/Mint-style stability)

`sigmaos-dpkg` is the SigmaOS analogue of Debian `dpkg`. For Debian-like
stability on installed systems:

- [ ] Signed `.deb` publish into `trixie-sigmaos` via `SigmaOS-pkgs-deb/scripts/publish-deb.sh` (maintainer GPG key `SIGMAOS_DEB_SIGN_KEY` from CI secrets).
- [ ] Repo served over HTTPS at `SIGMAOS_DEB_REPO_URL`; referenced when building the Debian live image.
- [ ] Installed-system verification on clean trixie: `apt install sigmaos-dpkg`; `piuparts` install/upgrade and `autopkgtest` smoke green in CI.
- [ ] Differential tests vs Debian `dpkg` current as point releases land; bump `COMPONENT.toml` `next_milestone` when a gate flips.

## Maintenance & R&D (Debian-like stability)

- Track Debian `dpkg` stable releases (Debian `stable`/point releases) and backport behavior fixes where compatible with SigmaOS identity.
- Maintain a compatibility matrix: every `dpkg` subcommand/flag SigmaOS supports vs. Debian reference, with exit-code/stderr fidelity notes.
- Regression watch: run the component test suite on every Debian point release in CI; record results in `wiki/Regression-matrix.md`.
- Research: reproducible `.deb` builds (`SOURCE_DATE_EPOCH`, deterministic ar members, `gzip -n`) for bit-identical packages across rebuilds.

## See Also

- [Home](Home.md)
- [SigmaOS connector](https://github.com/AaryanSinghChauhan09/SigmaOS) — fleet registry and hub

---

*This page summarizes registry metadata; implementation status is established from the component repository's source, CI, and release evidence.*
