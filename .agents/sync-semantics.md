# synx — sync semantics & invariants

Hard invariants behind deletion safety, suppression, and the git gate.
Opened from AGENTS.md → References. Violating any bullet here can silently
delete user data on a live repo — read fully before changing sync planning,
applies, baseline writes, or suppression.

## Sync semantics

- `.git/` **is synced by design**; the gate only pauses it during active git operations.
- At handshake the agent reports its normalized git remotes and the client compares them with its own. If both roots are identifiable repos and share no remote, the client refuses (`--allow-repo-mismatch` overrides).
- In the initial-sync plan, deletions propagate only with baseline evidence: the surviving copy must be byte-identical to the last converged state. First run has no baseline → nothing is deleted (stale-path safety).
- The baseline file starts with a format header (`BASELINE_HEADER`); a file without it, or with a body that does not decode, loads as an empty baseline. A file written by a build that could record paths the peer never held would otherwise be read as deletion evidence and remove the local copy of every falsely recorded path. The empty baseline is the first-run state: nothing is deleted, both sides merge, and the next confirmed save overwrites the file.
- A directory's identity is its kind, so the baseline can't prove what it held: `build_plan` deletes a directory only when nothing beneath it survives the plan on that side (`spare_dirs_with_survivors`); otherwise it stays and travels with its kept children. A directory delete removes everything beneath it. Without this rule, every reconnect deleted the objects git had written into a `.git/objects/xx/` that `git gc` had emptied and the next write recreated.
- **The baseline may only record what the peer confirmed applying.** A path written there while the peer doesn't hold it is read as a deletion by the next session, which then deletes the last copy — that is how a live repo lost a commit. Two confirmation points, and no others: init sync (the peer's `SyncDone` follows every apply, and anything it failed arrives as `ApplyFailed` first — `sync.rs` keeps those paths out of the seed) and the live barrier (`LiveBaseline::begin_barrier` snapshots at `Ping`, `commit_barrier` writes it when `Pong` returns). Session teardown persists nothing: unconfirmed claims are dropped, and the next session re-derives them from the manifest exchange.
- `ApplyFailed { path, reason }` — not a bare `Error` — is what an apply failure owes the sender, so it can `LiveBaseline::forget` the path and void any snapshot claiming it.
- A `Ping` arriving while `.git/` ops sit in the gate's defer queue is queued behind them: answering early would confirm work that hasn't been applied. Teardown drains that queue (`GitGate::close`) rather than dropping it.
- Replaying that queue never overwrites what our own git operation wrote: a queued peer op on a path we touched while it waited (`deferred_out`) is dropped with `ApplyFailed` and our version stands — at teardown too. If it were applied, the peer's refreshed pre-rebase index would land on the rebased repo, and git would show the whole rebase as uncommitted changes.
- Gate freshness reads only what git writes: a sequencer directory (`rebase-merge/`, `rebase-apply/`) is as fresh as its newest child, never its own mtime. synx's own applies (tmp+rename, unlink) bump that mtime. When it counted, every replayed op re-armed the gate and froze the peer mid-rebase for `STALE_AFTER` per op. A stopped operation older than `STALE_AFTER` syncs like any quiet state.
- The sender asks the gate for each `.git/` event right before reading its state, never once per batch. A replay after a rebase ships hundreds of objects and outlasts the gap before the user's next git command; a single check at the start of the batch let that command's fresh `rebase-merge/interactive` through. On the peer that file armed the gate for `STALE_AFTER`. The peer queued the sender's removal of it, took its own echo of the directory it had created for local git work, and once settled sent the directory back and refused the delete. Both sides were left with an empty `.git/rebase-merge`, and git reported a rebase in progress after a checkout.
- A marker file synx wrote for the peer never arms the gate while it stays at the mtime synx left (`GitGate::note_applied`, `git_busy`'s `applied`): it is the peer's operation, not one here. When it did count, the peer's fresh `rebase-merge/interactive` shut this side's gate for `STALE_AFTER` and queued the peer's own removal of it behind that gate. A git command here rewrites the file and moves its mtime, so it counts again.
- The gate reads the same markers in every linked worktree's admin dir, `.git/worktrees/<name>/`: a commit in a worktree locks its index and moves its branch ref inside the synced `.git/` just like one in the main checkout.
- Type mismatch (file vs dir vs symlink) → conflict surfaced, skipped, never blind-applied.
- The remote manifest is filtered through the **local** ignore stack before planning (agent doesn't know our rules).
- Echo suppression is state-based (recorded mtime/hash, plus permission bits for files, vs current on-disk state), not a time window — user edits during apply still flow, and so does a chmod, which moves no mtime. A directory synx created (`MkDir`, or on the way to an applied file or symlink) is recorded by kind and permission bits (`ApplyState::Dir`), never mtime: its mtime moves with every later apply beneath it. When synx missed the echo, it went out as a local change. While git was busy here, it was queued as our git operation's work, and we refused the peer's delete of that directory as superseded.
- A peer copy that equals the baseline while the local file has changed since is stale — typically our own send echoed back while a long transfer held the queued local events. The client refuses it with `ApplyFailed` and keeps its version (`is_stale_peer_copy`). When the client applied it, the old content came back and the echo mark swallowed the queued local change, so the old content won on both sides. A commit lost its branch ref that way. A genuine peer change never matches the baseline. The agent keeps no baseline, so the guard is client-side only.
- A file's permission bits (`PERM_BITS`, rwx) are part of convergence: equal content under different bits is not converged (`build_plan` re-sends it; equal mtimes → local wins) and receiver dedup (`is_already_equal`) never skips a mode change. A drifted exec bit is a change to git (`core.fileMode`) on the stale side, and a `git add` there stages it into the synced index.
- The stale-create guard fires only for deletes made **here** (`mark_deleted` / `mark_observed_deleted`, TTL-bounded). A delete applied on the peer's instruction uses `mark_applied_delete`: one connection delivers that peer's messages in order, so its later content for the path is newer, never stale. `apply_delete` records that mark itself, for every path it removed: the peer names one directory, and the watcher reports each child as it vanishes, so a child without the mark reads as a delete made here. Deletes and renames applied during init sync, on the client and on the agent, take the same mark. Dropping that content (when a checkout or rebase removes a file and restores it) loses the file here while the sender records it converged, and the next session reads that baseline as deletion evidence and removes the sender's copy too.
- A path recorded as gone takes everything beneath it out of the record: `LiveBaseline::remove` drops the subtree, and a delete mark (`mark_deleted`, `mark_applied_delete`) drops the `Set` records under the path. The watcher reports a removed directory as one path and the wire carries one `Delete` for it. A baseline entry or a `prior_hash` left beneath it claims the peer still holds a file it removed with the directory: the same content put back (`git checkout master && git pull` over a directory the old branch lacks) goes out as a `Touch` the peer drops, the sweep compares it with the stale entry and stays silent, and the next session reads the claim as a deletion on the peer and removes the local copy. A refused directory delete clears the subtree too: the peer deleted all of it.
- A planned pull is converged only once its content was applied here (`pulled` in `sync.rs`). A path that vanished on the remote after its manifest is answered with `ApplyFailed`, never `Delete`: a checkout or an atomic save removes a file for a moment, and a `Delete` cost the client its copy while the baseline recorded the remote's entry as held — the next session read that as a local deletion and removed the remote copy too.
- A live `Delete` from the peer spares what the peer has not seen (`has_unsent_local_change`, `apply_delete_keeping`): a file or symlink that differs from the baseline, or has no baseline entry, stays — with the directories holding it — and the delete is answered with `ApplyFailed`. The peer deleted the converged copy; ours carries a change still queued. Under a deleted directory the converged files go and only the unsent ones remain; ignored files go with their directory. Client-side only: the agent keeps no baseline.
- Tmp files orphaned by a killed synx are removed by the manifest walk once older than `ORPHAN_TMP_AGE` (`walker.rs`). A running transfer refreshes its tmp's mtime with every chunk, so another synx's in-flight file is never touched.
- Stale-`.git/` recovery (`sync.rs`): local `.git/` wiped to match remote only when the baseline proves `.git/` was previously converged; otherwise kept and pushed.

## Errors

`anyhow` throughout. Client classifies via `is_fatal` (`sync.rs`) — fatal strings:
`"protocol mismatch"`, `"invalid local path"`, `"remote must be "`, `"refusing to sync"`.
Anything else → reconnect with exponential backoff (1 s → 30 s cap). **New fatal
conditions must be added there** or the client reconnect-loops forever.

## Fs safety chain

peer-requested mutation → `peer.rs::apply_*` → `resolve_beneath` (rejects lexical
traversal and symlink ancestors) → tmp file **beside the destination**
(`.synx-tmp-<pid>-<nanos>`, same dir so rename(2) stays atomic) → rename.
The watcher filters `is_internal_temp` so our own writes never echo back.

## Troubleshooting

| Symptom | Cause / fix |
|---------|-------------|
| `DeserializeUnexpectedEnd` on connect | wire format changed without a `PROTOCOL_VERSION` bump |
| client reconnect-loops on a config error | error string missing from `is_fatal` — add it |
| repo identity corrupted after test runs | roots reused across Both-mode cases — recreate fresh |
| watcher silent under unreadable dirs | by design: `watch_subtree_tolerant` skips them and warns once; fix the perms |
| same files re-sync every session | the apply fails on the other side (`ApplyFailed` keeps the path out of the baseline), or its filesystem can't store the permission bits; equal content is never re-sent, whatever the mtime |
| the older edit wins a conflict | clock skew between hosts in both mode (mtime-wins) — NTP or explicit `--mode` |
| protocol mismatch error at handshake | old/new binaries mixing — upgrade synx on both sides |
