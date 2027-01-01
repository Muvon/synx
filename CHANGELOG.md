# Changelog

## [0.3.1] - 2027-01-01

Existing files inside newly created directories are now reported by the watcher.

### 🐛 Bug Fixes & Stability

- **watcher**: report existing files inside new directories `98bb5721`

## [0.3.0] - 2026-12-28

Syncs now prevent concurrent runs for the same root.

### ✨ New Features & Enhancements

- **sync**: prevent concurrent syncs per root `a8080642`

### 🔧 Improvements & Optimizations

- **workflows**: adjust Rust dependency caching `eea12a19`
- **workflows**: switch rust toolchain action to muvon/ci-workflow `3beee5dc`

### 📚 Documentation & Examples

- **docs**: clarify sync behavior and operating requirements `9264c4a3`

## [0.2.0] - 2026-12-06

Unversioned baseline files are rejected, and outgoing sync events wait until Git settles.

### 🚨 Breaking Changes

- **baseline**: reject unversioned baseline files `935da3d7`

### 🔧 Improvements & Optimizations

- **ci**: schedule CI and gate musl builds `3e70e822`

### 🐛 Bug Fixes & Stability

- **sync**: defer outgoing events until Git settles `7ed08826`

## [0.1.11] - 2026-11-29

Sync now preserves restored files after peer deletions and local changes during deletes and pulls; macOS support is limited to Apple Silicon.

### 🔧 Improvements & Optimizations

- **workflows**: pin workflow actions to commit SHAs `efdb769a`
- **workflows**: upgrade Rust toolchain to 1.99.1 `9eecf846`

### 🐛 Bug Fixes & Stability

- **sync**: preserve restored files after peer deletions `d51d1295`
- **macos**: restrict macOS support to Apple Silicon `ede761e2`
- **sync**: preserve local changes during deletes and pulls `937494d6`

## [0.1.10] - 2026-10-24

### 📋 Release Summary

Stale peer copies are now rejected, and Git locks are honored during synchronization.

### 🐛 Bug Fixes & Stability

- **peer**: reject stale peer copies and honor Git locks `6cf0ef41`

## [0.1.9] - 2026-10-24

### 🔧 Improvements & Optimizations

- **dependencies**: upgrade dirs and zstd dependencies `ab4effb3`
- **dependencies**: upgrade Rust dependencies `873a7748`

## [0.1.8] - 2026-10-24

### 🔧 Improvements & Optimizations

- **sync**: rework synchronization state and protocol handling `22a0236a`
- format Rust code at 120 columns `6c0c5ea2`

## [0.1.7] - 2026-10-13

### 📋 Release Summary

File watching now limits inode-based rename pairing to macOS and avoids pairing stale inode events.

### 🐛 Bug Fixes & Stability

- **watcher**: restrict inode rename pairing to macOS `c65c0d67`
- **watcher**: prevent stale inode rename pairing `51ad2fc7`

## [0.1.6] - 2026-10-10

### 📋 Release Summary

Sync deletion now preserves paths that are marked for retention.

### 🐛 Bug Fixes & Stability

- **sync**: preserve retained paths during sync deletion `1fa1e782`

## [0.1.5] - 2026-10-06

### 📋 Release Summary

Replay now protects local Git changes, and synchronization confirms state before saving baselines.

### 🐛 Bug Fixes & Stability

- **peer**: protect local git changes during replay `713631d3`
- **sync**: confirm state before saving baselines `9ad38f0a`

### 📚 Documentation & Examples

- **agents**: clarify sync architecture guidance `8a2828d1`

### 🔄 Other Changes

1 maintenance, dependency, and tooling update not listed individually.

## [0.1.4] - 2026-09-05

### 📋 Release Summary

This release introduces a breaking change to sync behavior: excluded manifest subtrees are preserved, and mismatched Git repositories are prevented (0c857c29, 08dc49ed). Sync reliability is improved by preserving files, deletes, renames, and file identities—including during Git operations—while correctly handling ignore rules and forwarding observed deletes (2b540cec, 9f4e99f2, 2ec638a1, 1b277799, 8f7c4a7b, 84b54211). Sync also reduces memory and I/O overhead (22a89c22).


### ✨ New Features & Enhancements

- **sync**: preserve excluded manifest subtrees `0c857c29`
- **sync**: prevent git repository mismatches `08dc49ed`

### 🔧 Improvements & Optimizations

- **workflows**: cancel superseded CI runs `d2a7edab`
- **sync**: avoid cloning manifest entry in assertion `06a013df`
- **sync**: reduce sync memory and I/O overhead `22a89c22`
- **release**: update macOS runner versions `3bc23809`
- **rust**: pin toolchains to 1.98.0 `ddd85ecf`
- **coverage**: enable coverage reporting `f464e438`
- **tests**: extract module tests `87c8a8b6`
- **sync**: return manifest walk directly `bd0f1ebe`

### 🐛 Bug Fixes & Stability

- **peer**: preserve files after deletes `2b540cec`
- **sync**: preserve activity and rename state `9f4e99f2`
- **sync**: preserve renames and file identities `2ec638a1`
- **walker**: exclude external ignore rules from manifests `1b277799`
- **watcher**: forward observed deletes to peers `8f7c4a7b`
- **sync**: preserve .git during git operations `84b54211`

### 📚 Documentation & Examples

- **agents**: document applied delete suppression `cb5d62df`
- clarify sync, testing, and release flow `82d74946`

### 🔄 Other Changes

2 maintenance, dependency, and tooling updates not listed individually.

## [0.1.3] - 2026-08-29

### 📋 Release Summary

This release improves synchronization reliability by reconciling missed filesystem events and safely skipping inaccessible directories during monitoring (a69d4efc, 3001d5c5). Documentation updates correct the installation command, crates.io references, and repository metadata (280e2df2).


### 🐛 Bug Fixes & Stability

- **sync**: reconcile missed filesystem events `a69d4efc`
- **watcher**: skip inaccessible subtrees during watch `3001d5c5`

### 📚 Documentation & Examples

- **readme**: fix broken install one-liner, crates.io refs, and repo metadata `280e2df2`

## [0.1.2] - 2026-08-07

### 📋 Release Summary

This release improves data safety during synchronization by verifying Git repository presence before performing wipe operations (7d69862d).


### ✨ New Features & Enhancements

- **sync**: verify git presence via baseline before wiping `7d69862d`

## [0.1.1] - 2026-07-26

### 📋 Release Summary

This release significantly improves system performance through optimized I/O, memory usage, and faster file synchronization (a7d64dab, 971feb44). Users will also benefit from enhanced filesystem security, increased stability, and expanded technical documentation (945b9bf3, 8dc1e45f).


### 🔧 Improvements & Optimizations

- **core**: enhance filesystem security and stability `945b9bf3`
- **manifest**: optimize walking and caching efficiency `a7d64dab`
- **peer**: format line wraps `06a311d5`
- **agent**: optimize I/O, manifest sync and memory `971feb44`

### 📚 Documentation & Examples

- **readme**: expand feature set and technical details `8dc1e45f`

All notable changes to this project will be documented in this file.

## [Unreleased]

### Performance

- Fold nested ignore-file discovery into the parallel manifest walk, removing
  one complete tree traversal at startup while arming the watcher before any
  scan begins.
- Make manifest cache reads immutable and batch walker results per worker,
  eliminating the global per-entry mutex and channel handoff.
- Reuse walker metadata, skip unchanged cache/baseline writes, and bypass zstd
  for common pre-compressed file formats.

## [0.1.0] - 2026-07-06

### 📋 Release Summary

This release introduces fast, real-time bidirectional file synchronization featuring an efficient delta transfer protocol, parallelized processing, and intelligent Git integration (3091d4bf, b347aae1, c2ea0c1e, 66355e36, f2575a89). Connection resilience and data integrity have been significantly improved through enhanced file handling, content-based deduplication, and atomic operations (d08a2d2e, 8c9eb535, c3fd1eb6). Additionally, several bug fixes resolve issues with file conflicts, deletion persistence, and watcher reliability to ensure a more stable syncing experience (b9f12868, 182ca3fe, c412643d, c7dc3121).


### ✨ New Features & Enhancements

- **sync**: implement live baseline and git gate `66355e36`
- **sync**: implement three-way diff for deletions `6d0ba9b4`
- **sync**: pause .git synchronization during active git operations `f2575a89`
- **agent**: implement event suppression and race prevention `09b2efd6`
- **agent**: improve file handling and connection resilience `d08a2d2e`
- **sync**: implement rsync-style delta transfer protocol `b347aae1`
- **sync**: parallelize file hashing and transfers `c2ea0c1e`
- **peer**: implement content-based deduplication via Touch `8c9eb535`
- **sync**: implement mtime-based echo suppression `311ec2b1`
- **core**: initialize synx real-time file synchronization utility `3091d4bf`

### 🔧 Improvements & Optimizations

- **github**: migrate to shared and reusable workflows `154dd330`
- **sync**: consolidate session state into SessionCtx `eb486ac5`
- **protocol**: replace bincode with postcard serialization `a6b975a1`
- **legal**: migrate project license to Apache-2.0 `754a933b`
- **peer**: enforce atomic renames for file finalization `c3fd1eb6`
- **github**: implement comprehensive ci/cd and installer `a0855800`

### 🐛 Bug Fixes & Stability

- **sync**: recover from stale local git state `c7dc3121`
- **peer**: ignore stale git lock markers `e014209c`
- **sync**: handle file operation errors and type conflicts gracefully `b9f12868`
- **peer**: verify blake3 hash of chunked transfers `b85524aa`
- **sync**: prevent stale file resurrection after deletion `182ca3fe`
- **sync**: improve file matching and watcher reliability `c412643d`
- **peer**: suppress duplicate logs on remote agent `d0db3806`

### 🔄 Other Changes

6 maintenance, dependency, and tooling updates not listed individually.
