# SigmaOS-dpkg

`dpkg`-compatible Debian package manager core for SigmaOS — `.deb` ar
archive parsing, `deb822` control parsing, the status database,
diversions, triggers, and alternatives, plus a `sigmaos-dpkg` CLI
covering the install/remove/purge/query surface.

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
- `build` — package description model (`Pkgbuild`)

CLI (`sigmaos-dpkg`):

```sh
sigmaos-dpkg install [--force] [--force-conf<keep|new|old|miss>] [--root DIR] <file.deb>...
sigmaos-dpkg remove|purge [--root DIR] <pkg>...
sigmaos-dpkg list
sigmaos-dpkg info|files|md5sums|conffiles <pkg>
sigmaos-dpkg divert add|remove|list|truename ...
sigmaos-dpkg triggers
sigmaos-dpkg alternatives install|remove|auto|manual|select|display|list ...
sigmaos-dpkg verify <pkg>
sigmaos-dpkg inspect <file.deb>
sigmaos-dpkg status-file
```

`--root DIR` redirects all state paths for chroot/container installs.

## Consumers

Shared `.deb` engine for the fleet: `SigmaOS-reprepro`
(`includedeb`/`includedsc`/`includechanges` pool ingestion) and
`SigmaOS-dpkg-split` (`-s`/`-j` archive splitting via `DebArchive`)
depend on the `sigmaos_dpkg` crate; the `sigmaos-dpkg-*` tool family
(`dpkg-deb`, `dpkg-query`, `dpkg-parsechangelog`, …) builds on it.

## Verification

```sh
cargo fmt --check && cargo clippy -- -D warnings
cargo test
```

## For AI agents

- Read `.agents/skills/sigmaos-dpkg-maintenance/SKILL.md` before
  changing code, tests, manifests, or docs.
- State files live under the dpkg admin dir; `--root` must keep every
  path relative to it — never hardcode `/var/lib/dpkg`.
- Keep `COMPONENT.toml` `next_milestone` and `STATUS.md` truthful.

## See Also

- [SigmaOS-dpkg-divert](https://github.com/AaryanSinghChauhan09/SigmaOS-dpkg-divert) — diversion management
- [SigmaOS-dpkg-trigger](https://github.com/AaryanSinghChauhan09/SigmaOS-dpkg-trigger) — trigger dispatcher
- [SigmaOS-dpkg-split](https://github.com/AaryanSinghChauhan09/SigmaOS-dpkg-split) — `.deb` archive splitting
- [SigmaOS-debconf](https://github.com/AaryanSinghChauhan09/SigmaOS-debconf) — debconf configuration framework
