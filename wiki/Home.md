# SigmaOS-dpkg

`dpkg`-compatible Debian package manager core for SigmaOS — `.deb` ar

**Status:** Implemented · rust · GPL-3.0-or-later

## Component Contract

- **Provides:** `sigmaos-dpkg`
- **Depends on:** none declared
- **Test evidence:** `GitHub Actions CI workflow present (.github/workflows)`

## Modules

- `alternatives`
- `build`
- `control`
- `db`
- `deb`
- `diversions`
- `triggers`

## Overview

`dpkg`-compatible Debian package manager core for SigmaOS — `.deb` ar
archive parsing, `deb822` control parsing, the status database, diversions,
triggers, and alternatives, plus a `sigmaos-dpkg` CLI covering the
install/remove/purge/query surface.

- **Category:** Package Management
- **Engine:** package_manager
- **Language:** Rust

## What it implements

Library (`sigmaos_dpkg`) modules:

- `deb` — `.deb` ar archive parsing (`DebArchive`: control + data
  payloads)
- `control` — `deb822` control-file parsing (stanzas, fields,
  continuation lines)
- `db` — status database (`/var/lib/dpkg/status`-style records),
  install/remove/purge state machine, conffile policy
  (`--force-confnew|confold|confmiss|confkeep`)
- `diversions` — `dpkg-divert` state (`<admindir>/diversions`)
- `triggers` — explicit + file triggers (`triggers/` directory,
  `path`- and `interest`-based dispatch)
- `alternatives` — `update-alternatives` symlink farm
  (`<admindir>/alternatives/`)
- `build` — PKGBUILD-style package description model (`Pkgbuild`)

CLI (`sigmaos-dpkg`):

```sh
sigmaos-dpkg install [--force] [--force-conf<keep|new|old|miss>] [--root DIR] <file.deb>...
sigmaos-dpkg remove|purge [--root DIR] <pkg>...
sigmaos-dpkg list
sigmaos-dpkg info <pkg>
sigmaos-dpkg files|md5sums|conffiles <pkg>
sigmaos-dpkg divert add|remove|list|truename ...
sigmaos-dpkg triggers
sigmaos-dpkg alternatives install|remove|auto|manual|select|display|list ...
sigmaos-dpkg verify <pkg>
sigmaos-dpkg inspect <file.deb>
sigmaos-dpkg status-file
```

`--root DIR` redirects all state paths for chroot/container installs.

## Consumers

This crate is the shared `.deb` engine for the fleet: `SigmaOS-reprepro`
(`includedeb`/`includedsc`/`includechanges` pool ingestion),
`SigmaOS-dpkg-split` (`-s`/`-j` archive splitting via `DebArchive`), and
the `sigmaos-dpkg-*` tool family (`dpkg-deb`, `dpkg-query`,
`dpkg-parsechangelog`, …) each ship as their own `.deb`.

## Build & Test

```sh
cargo build
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```

Tests follow AAA pattern; package state transitions are covered by
integration fixtures under `tests/`.

## Packaging

Library + CLI crate; consumed in-tree by `SigmaOS-reprepro` and
`SigmaOS-dpkg-split` via the `sigmaos_dpkg` crate dependency. The
`sigmaos-dpkg-*` tool family members each ship their own `.deb` via
their `scripts/build-deb.sh`.

## What's next

- Harden edge cases, extend differential tests against the reference behavior, and wire the component into the ISO image / dependent suites.
- Agent entry points: `AGENTS.md` (rules), `STATUS.md` (current state + fleet connections), `COMPONENT.toml` (contract), `wiki/` (full docs).

## See Also

- [SigmaOS-dpkg-divert](https://github.com/AaryanSinghChauhan09/SigmaOS-dpkg-divert) — diversion management
- [SigmaOS-dpkg-trigger](https://github.com/AaryanSinghChauhan09/SigmaOS-dpkg-trigger) — trigger dispatcher
- [SigmaOS-dpkg-split](https://github.com/AaryanSinghChauhan09/SigmaOS-dpkg-split) — `.deb` archive splitting
- [SigmaOS-debconf](https://github.com/AaryanSinghChauhan09/SigmaOS-debconf) — debconf configuration framework

## Links

- [Repository](https://github.com/AaryanSinghChauhan09/SigmaOS-dpkg)
- [README](../README.md) · [AGENTS](../AGENTS.md) · [COMPONENT.toml](../COMPONENT.toml)
- [SigmaOS Fleet Registry](https://github.com/AaryanSinghChauhan09/SigmaOS)
- [SigmaOS Documentation](https://github.com/AaryanSinghChauhan09/SigmaOS/wiki)
