# Releasing

A release is two static (musl) linux x86-64 builds of one program, attached
to a GitHub release with `checksums.txt` (sha256):

- `cherenkov_<version>_linux_amd64.tar.gz`: the default, append-only build.
- `cherenkov-purge_<version>_linux_amd64.tar.gz`: the `purge` feature, which
  has `store prune`.

The build is `.goreleaser.yaml` (GoReleaser's `rust` builder, cargo-zigbuild
and zig), the same shape as reprise's. `.github/workflows/release.yml` runs
it. Only the owner tags.

## Steps

1. Set `version` in `crates/root/bin/cherenkov/Cargo.toml` (the `cherenkov`
   crate; the tag must equal it), let `Cargo.lock` follow (`cargo check`), and
   commit it on `main` once `just check` and `just check-purge` are green.
2. Tag that commit: `git tag vX.Y.Z` (for a prerelease, `vX.Y.Z-rc.1`; the
   crate version is then `X.Y.Z-rc.1`, and the release is marked prerelease).
3. Push the tag: `git push origin vX.Y.Z`.

The workflow refuses a tag that is not `v` plus the `cherenkov` crate's
version (`scripts/check-release-tag.sh`), builds both flavours, and publishes.
A bad tag is deleted (`git push origin :refs/tags/vX.Y.Z`) and set again after
the fix; no release exists until the build passes.

## Consuming a release

```bash
v=X.Y.Z
curl -fsSLO "https://github.com/<owner>/cherenkov/releases/download/v$v/cherenkov_${v}_linux_amd64.tar.gz"
curl -fsSLO "https://github.com/<owner>/cherenkov/releases/download/v$v/checksums.txt"
sha256sum -c checksums.txt --ignore-missing
tar -xzf "cherenkov_${v}_linux_amd64.tar.gz" cherenkov
```

## Checking the build without a tag

- `just release-snapshot` runs GoReleaser locally without publishing (needs
  `goreleaser`, `zig`, `cargo-zigbuild`, `protoc`).
- The workflow's manual run (`workflow_dispatch`) does the same in Actions.

## Adding a platform

A `targets:` entry in `.goreleaser.yaml` (both builds), a `cherenkov-purge`
meta archive entry for it (that archive renames the binary, see the comment
there) and its Rust target in the workflow's toolchain step. macOS targets build natively and need a macOS
runner (reprise's `release-completer.yml` builds everything on one, as
GoReleaser OSS cannot merge builds from several runners); Windows and macOS
wait for `.plan/cross-platform/plan.md`.

## Why musl

The binaries are fully static, so they run on any Linux whatever its glibc; a
glibc build made on a runner is refused by an older image.
