# synx

> Fast, real-time two-way file sync over SSH. One command, no daemons — a simpler Mutagen alternative, written in Rust.

[![CI](https://github.com/muvon/synx/actions/workflows/ci.yml/badge.svg)](https://github.com/muvon/synx/actions/workflows/ci.yml)
[![Coverage](https://img.shields.io/endpoint?url=https%3A%2F%2Fraw.githubusercontent.com%2FMuvon%2Fsynx%2Fbadges%2Fcoverage.json&style=flat-square)](https://github.com/Muvon/synx/actions/workflows/ci.yml)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

**Contents:** [Why synx](#why-synx) · [Install](#install) · [Quick start](#quick-start) · [Sync modes](#sync-modes) · [Ignore rules](#ignore-rules--authoritative) · [How it works](#how-it-works) · [Troubleshooting](#troubleshooting) · [Limits](#limits--future-work)

```
synx  /Users/dk/proj  ◀─▶  dev@beefy:/srv/proj
✓ connected
• manifests:  local 1243  •  remote 1180 (47 ignored)
• plan: push 78 files (4.2 MiB) 6 dirs 0 links  •  pull 14 entries
✓ initial sync: 4.2 MiB sent, 312 KiB received in 1.4s
• watching for changes — ctrl+c to stop
  → src/main.rs  3.1 KiB
  ← README.md   824 B
```

## Why synx

- **One command, no daemons.** `synx ./here you@there:/path` — that's it. No
  config files, no session manager, no agents to register.
- **Respects `.gitignore` everywhere.** synx reads every `.gitignore` in the
  tree, at any depth. Files that match are *never* synced, in either direction.
- **Real-time, both ways.** A filesystem watcher on each side sends changes as
  you save, after a 200 ms debounce. Push, pull, or two-way (default).
- **Hashing and transfer.** synx hashes files with blake3 on all cores and
  caches the hashes, so a re-run does not hash unchanged files again. When a
  large file has changed between runs, it sends an rsync-style delta. Traffic is
  compressed with zstd, large files go in chunks, and file writes are atomic.
- **Just SSH.** Uses your existing `ssh` setup — keys, agents, `~/.ssh/config`,
  `ProxyJump`. No new auth to manage.
- **Git-aware.** synx pauses `.git/` sync during a git operation (rebase, merge,
  cherry-pick, etc.), so the other side does not get a repo in mid-operation. The
  pause ends once the operation has stood still for 10 minutes.
- **Wrong-repo protection.** If both folders are git repositories with remotes
  but have none in common, synx refuses to sync them (`--allow-repo-mismatch`
  overrides).
- **macOS + Linux.** FSEvents on macOS, inotify on Linux, via the `notify`
  crate.

## Install

```sh
# one-liner (Linux x86_64 + ARM64, macOS Apple Silicon)
curl -fsSL https://raw.githubusercontent.com/Muvon/synx/master/install.sh | sh

# from source
git clone https://github.com/Muvon/synx.git && cd synx
cargo install --path .
```

You need synx **on both ends**: your local machine *and* the remote. The
quickest way is to run the one-liner on each host. If you already have a
release build for the remote's OS and CPU, copy it over:

```sh
scp target/release/synx user@host:~/.local/bin/synx
ssh user@host 'chmod +x ~/.local/bin/synx'
```

## Quick start

```sh
# two-way sync (default)
synx ./src dev@host:/srv/app/src

# one-way push (local → remote)
synx ./build host:/var/www --mode push

# one-way pull (remote → local)
synx ./nginx host:/etc/nginx --mode pull

# do the initial sync and exit (no live watch)
synx ./code host:/work --once

# show what would happen, do nothing
synx ./code host:/work --dry-run

# verbose logging
synx ./code host:/work -v        # debug
synx ./code host:/work -vv       # trace

# SSH on a non-standard port
synx ./code host:/work --ssh-opts "-p 2222"

# synx isn't in PATH on the remote
synx ./code host:/work --remote-synx /full/path/to/synx

# tilde expansion works
synx ~/notes host:~/notes
```

## Sync modes

| Mode | Direction | Conflict | Initial sync |
|------|-----------|----------|--------------|
| `push` | local → remote | local always wins | sends files that are missing or different on the remote |
| `pull` | remote → local | remote always wins | fetches files that are missing or different locally |
| `both` (default) | bidirectional | **newer mtime wins** | merges both sides |

**Deletions.** The first initial sync of a local folder deletes nothing. It does
overwrite: when a file differs, the winning side's version replaces the other
one. After that, a file you delete on one side is also deleted on the other, even
if synx was not running at the time. If the other copy has changed since the last
sync, the initial sync keeps it; while synx is watching, only your local copy has
this protection. In `push` and `pull` mode, deletions go only in the direction
of the mode.

## Ignore rules — authoritative

synx loads **every `.gitignore`** under your sync root (plus an optional
`.synxignore` with identical syntax) and treats them as the single source of
truth for what *isn't* synced. This applies to:

1. **The initial walk** — ignored files never enter the manifest, the file list
   that each side sends the other.
2. **The remote manifest** — synx drops remote files that match your local
   `.gitignore` *before* it decides what to transfer, so you don't accidentally
   pull a `target/` or `node_modules/` that the remote happened to have.
3. **Live events** — synx neither sends nor accepts changes to ignored paths.

One exception: when you delete a directory, synx removes it on the other side
with everything in it, ignored files included.

**Dotfiles are NOT special.** `.env`, `.git/`, `.vscode/`, etc. are synced
just like any other path unless your `.gitignore` (or `.synxignore`) excludes
them. If you don't want to sync `.git/`, add a line to `.synxignore`:

```sh
echo '/.git' >> .synxignore
```

If you change a `.gitignore` mid-session, restart synx to pick up the new
rules.

## How it works

```
┌─ local (client) ──────────────┐         ┌─ remote (agent) ─────────────┐
│                               │   ssh   │                              │
│  watcher (notify) ──┐         │ ◀─────▶ │  watcher (notify) ──┐        │
│  walker (parallel)  │         │  stdio  │  walker (parallel)  │        │
│  hash cache         │         │ postcard│  hash cache         │        │
│                     ▼         │ + zstd  │                     ▼        │
│  ┌─────────────────────┐      │         │  ┌────────────────────┐      │
│  │ diff plan + executor│ ◀────┼─────────┼─▶│ message dispatcher │      │
│  └─────────────────────┘      │         │  └────────────────────┘      │
└───────────────────────────────┘         └──────────────────────────────┘
```

- The client runs `ssh user@host synx --agent /remote/path`. The same binary
  runs on both sides; agent mode is hidden from `--help`.
- Both sides walk their tree **once, in parallel**
  (`ignore::WalkBuilder::build_parallel()`). In that one pass they find nested
  ignore files and hash files with **blake3**. A persistent cache keyed on
  `(path, size, mtime)` in `~/.cache/synx/` (`~/Library/Caches/synx/` on macOS)
  means a re-run does not hash unchanged files again. Worker threads read the
  cache without locking and hand over their results in batches, so there is no
  global per-file lock. If nothing changed, synx does not rewrite its cache or
  baseline file.
- Manifests stream over the wire as length-prefixed postcard messages. synx
  compresses a message with zstd level 3 only when that saves space.
- The client compares the two manifests, minus ignored files, and works in this
  order: deletions → dirs → symlinks → files, then requests for the files it
  pulls (`FileGet`, or `PullDelta` when it has an older copy to patch), then
  `SyncDone`.
- **Delta sync.** When both sides have a file of 256 KiB to 256 MiB with
  different contents, the initial sync sends an rsync-style delta (`fast_rsync`,
  SIMD-accelerated librsync). The receiver sends a signature of its current
  copy, the sender computes a delta against it, and the receiver verifies the
  result with blake3 before accepting it. fast_rsync uses MD4 internally, so the
  blake3 check is the only integrity guarantee to rely on. Files outside that
  size range, and files that change while synx is watching, are sent in full.
- Files of **4 MiB** and up are streamed in **4 MiB chunks** to a temp file,
  then atomically renamed (`rename(2)`) into place. The original mode and mtime
  are preserved.
- **Three-way deletion diff.** synx keeps a baseline: a record of what both sides
  agreed on at the last successful sync. Without it, "the user deleted this file
  here" and "the peer created this file there" look the same, and synx would
  bring deleted files back. With it, synx can tell a real deletion (delete the
  other copy too) from a file that changed in the meantime (keep it).
- **Git gate.** During a git operation (rebase, merge, cherry-pick, revert,
  bisect, or a live `index.lock` / `HEAD.lock`), synx pauses `.git/` sync and
  queues `.git/` changes in both directions. It replays them about 5 seconds
  after git finishes. If the operation was already running when synx started,
  that initial sync leaves `.git/` out. The rest of your tree keeps syncing.
  synx stops pausing once git's state and lock files are older than 10 minutes,
  so a crashed git does not block the sync forever.
- In live mode both sides watch and send at the same time. The 200 ms debounce
  merges the bursts of events that editors and macOS FSEvents produce. Within a
  batch synx keeps one event per path, so a typical editor save
  (`Create+Modify`) is sent once, not twice.
- **Echo suppression is state-based, not time-based.** synx must not send back a
  change it has just received. When it applies an incoming change, it records the
  resulting mtime and permissions (or "deleted"). When the watcher then reports
  that path, synx compares the **current** state on disk to the record and drops
  the event only if they *match*. If you have changed the file in the meantime,
  the event goes through as usual, so there is no time window in which your edits
  are blocked.
- **Content dedup.** In live mode, if an incoming file matches what is already on
  disk (same size and permissions, and the same mtime or hash), synx skips the
  write. The bytes were still sent, but nothing changes on disk or in the log.
- synx runs SSH with `ControlMaster=auto` and a 60-second persist, so several
  synx runs to the same host reuse one TCP connection.

## Performance notes

- **First sync of a large repo** takes as long as hashing plus transfer. blake3
  hashes at multi-GB/s on modern hardware, and the parallel walker uses all your
  cores.
- **Re-sync of an unchanged repo** costs only the walk — the hash cache hit
  rate is ~100%, so nothing is re-hashed.
- **Live mode** sends a save 200–300 ms after you make it (the 200 ms debounce
  plus up to 100 ms until the next check). The rest depends on the file size and
  your network.
- **Delta sync** saves bandwidth when a large file (a log, a dump, a binary)
  changed slightly while synx was not running: the next start sends only the
  changed blocks.
- **Compression** is on by default (zstd level 3). On a local network,
  `--no-compress` can be faster for binary files that don't compress. synx
  already skips zstd for common compressed formats (archives, media, packages),
  so it doesn't spend CPU on files that cannot shrink.

## Troubleshooting

**"synx: command not found"** on the remote side.
synx must be in the `$PATH` that a command run over SSH gets, which can differ
from the one in your interactive shell. Check it with
`ssh user@host 'command -v synx'`. If that prints nothing, install synx there
(one-liner above) or pass `--remote-synx /full/path/to/synx`.

**Protocol mismatch.**
The two sides run synx versions that speak different wire protocols. Install the
same version on both.

**"refusing to sync: different git repositories".**
Both roots are git repos but have no remote in common, so synx refuses to merge
them. Point the remote path at the right directory, or pass
`--allow-repo-mismatch` if the mismatch is intentional (e.g. a fork and
its upstream).

**"Permission denied" on initial sync.**
If the denied path is inside the sync root, synx prints a warning, skips that
path, and keeps syncing the readable parts of the tree. If the sync root itself
is denied, check the permissions of the remote path. If the error appears before
any path is shown, check the SSH login with `ssh user@host`.

**Files keep getting re-synced.**
synx compares content and permissions, so it sends a file again only when one of
them differs. Look for warnings with `apply` and `failed` in the output: a file
that one side cannot write is sent again on every run. So is a file whose
permissions the other filesystem cannot store.

**The older edit wins a conflict.**
The clocks differ. In `both` mode the newer mtime wins, so the side whose clock
runs ahead wins even with an older edit. Either set both clocks via NTP or use
`--mode push` / `--mode pull` explicitly.

**Large file fails to transfer.**
There is no practical file-size limit: synx streams files of 4 MiB and up in
4 MiB chunks, well under its 64 MiB cap per message. If you hit
`message too large`, file a bug.

**`target/` (or `node_modules/`) is getting synced anyway.**
These are usually old copies that were already on the remote. synx does NOT
delete them, and it doesn't push or pull them either, because `.gitignore`
excludes them. To clean them up, delete them on the remote by hand once. (They
also go when you delete the directory that holds them.)

## Configuration

There's no config file. Everything is CLI flags. synx keeps this state on disk:

```
~/.cache/synx/<hash>.cache       # (size,mtime)→blake3 hash, per sync root
~/.cache/synx/<hash>.baseline    # what both sides last agreed on, per local folder
~/.cache/synx/<hash>.lock        # held while synx runs; a second synx on that folder refuses to start
~/.ssh/synx-%C                   # SSH ControlMaster sockets
```

On macOS the first three are in `~/Library/Caches/synx/`.

## Limits / future work

- **No three-way content merge.** If a file changed on both sides, the newer
  mtime wins and the other version is overwritten; synx does not merge the
  contents. Only deletions are three-way (they use the baseline). This is
  reliable as long as both clocks are right.
- **No daemon mode.** synx is foreground-only; `&` it or use `tmux`/`screen`
  for now. Daemonization with `synx status` / `synx stop` is planned.
- **Hash cache invalidation** is by (size, mtime) only. If a file changed in
  place but kept its size and mtime, synx uses the old hash and misses the
  change. Git takes a similar shortcut.

## Contributing

```sh
# clone and build
git clone https://github.com/Muvon/synx.git
cd synx
cargo build --release

# run tests
cargo test

# run synx locally against a remote
./target/release/synx ./src user@host:/srv/src -v
```

CI runs on pushes and pull requests to `main`, `master` and `develop`
(`.github/workflows/ci.yml`). Releases are built and published automatically
from tags (`.github/workflows/release.yml`).

## License

Apache-2.0 — see [LICENSE](LICENSE).
