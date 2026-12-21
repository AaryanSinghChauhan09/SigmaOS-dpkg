# Changelog

## Unreleased

### Added

- expose decompressed control/data tar member APIs with tests (2026-12-14, `759e6be`)
- Add --force-conf{keep,new,old,miss} conffile policies to install (2026-12-06, `a8ea70b`)
- dpkg conffile policies (--force-confnew/old/miss/keep) (2026-12-06, `ab33cb5`)
- Add update-alternatives support (alternatives module + CLI) (2026-12-06, `bb86900`)
- Add dpkg trigger support: interests, activations, file triggers (2026-12-06, `744ca9e`)
- Add dpkg diversions: diversions file, CLI, and unpack honoring (2026-12-06, `93504bd`)
- Add conffile lifecycle: parse, preserve on upgrade, config-files state (2026-12-04, `d4825dd`)
- payload tracking, .list/.md5sums info files, verify, --root unpack (2026-12-03, `2ef087c`)
- dpkg-status stanza I/O and sigmaos-dpkg CLI (2026-12-03, `9506c36`)
- .deb package builder with gzip/xz/zstd compression (2026-12-03, `9c51781`)
- implement real dpkg functionality — control parsing, .deb archives, status DB (2026-12-03, `6b7e001`)

### Fixed

- Fix usage text: escape braces in --force-conf flag listing (2026-12-06, `f4a2d93`)

### Changed

- fix DebianVersion revision-vs-absent ordering (2026-12-09, `18b387a`)
- fix verrevcmp punctuation ordering in version compare (2026-12-09, `47a1319`)
- Protect Essential packages from remove/purge unless --force (2026-12-06, `f249ac0`)
- Document maintainer script execution in CLI header (2026-12-04, `2305fd9`)
- Run maintainer scripts through the package lifecycle (2026-12-04, `9df07ce`)
- Update wiki: Standardize format with AAA pattern, principles, architecture (2026-11-22, `2efcb0a`)
