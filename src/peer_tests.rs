use super::*;
use crate::baseline::Baseline;
use crate::ignores::IgnoreStack;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

struct TestDir(PathBuf);

impl TestDir {
	fn new(label: &str) -> Self {
		let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
		let path = std::env::temp_dir().join(format!("synx-{label}-test-{}-{nonce}", std::process::id()));
		fs::create_dir_all(&path).unwrap();
		Self(path)
	}

	fn path(&self) -> &Path {
		&self.0
	}
}

impl Drop for TestDir {
	fn drop(&mut self) {
		let _ = fs::remove_dir_all(&self.0);
	}
}

fn file_entry(path: &str, content: &[u8]) -> Entry {
	Entry {
		path: PathBuf::from(path),
		kind: EntryKind::File,
		size: content.len() as u64,
		mtime: 1_700_000_000_123_456_789,
		mode: 0o640,
		hash: *blake3::hash(content).as_bytes(),
		link_target: None,
	}
}

fn kind_entry(path: &str, kind: EntryKind) -> Entry {
	Entry {
		path: PathBuf::from(path),
		kind,
		size: 0,
		mtime: 1_700_000_000_123_456_789,
		mode: 0o755,
		hash: [0; 32],
		link_target: None,
	}
}

fn session_ctx(root: &Path) -> SessionCtx {
	SessionCtx {
		root: root.to_path_buf(),
		mode: SyncMode::Both,
		compress: false,
		is_client: false,
		ignores: Arc::new(IgnoreStack::from_manifest(root, &[])),
		gate: GitGate::default(),
		baseline: LiveBaseline::disabled(),
	}
}

#[tokio::test]
async fn barrier_replies_wait_for_deferred_git_work_and_confirm_the_baseline() {
	let root = TestDir::new("barrier");
	fs::create_dir(root.path().join(".git")).unwrap();
	let mut ctx = session_ctx(root.path());
	ctx.baseline = LiveBaseline::seed(
		root.path().to_path_buf(),
		HashMap::from([(PathBuf::from("seeded"), file_entry("seeded", b"seed"))]),
		&Baseline::default(),
	);
	let suppress = Suppression::default();
	let pending = Pending::default();
	let writer = Arc::new(Mutex::new(Vec::new()));

	// A `.git/` op is queued behind a live git operation. Answering a barrier
	// now would tell the peer it is applied while it sits in the queue.
	fs::write(root.path().join(".git/index.lock"), b"lock").unwrap();
	let queued = file_entry(".git/objects/ee/769543", b"commit");
	handle_incoming(
		&ctx,
		Message::FileData {
			entry: queued.clone(),
			content: b"commit".to_vec(),
		},
		&suppress,
		&pending,
		&writer,
		true,
	)
	.await
	.unwrap();
	handle_incoming(&ctx, Message::Ping, &suppress, &pending, &writer, true)
		.await
		.unwrap();
	assert!(writer.lock().await.is_empty());
	let (_, queued_msgs) = ctx.gate.take_deferred();
	assert_eq!(queued_msgs.len(), 2);
	assert!(matches!(queued_msgs.last(), Some(Message::Ping)));

	// With the queue clear, a barrier is answered and its reply is what
	// authorizes the baseline write.
	let recorded = file_entry("pushed", b"body");
	ctx.baseline.set(recorded.clone());
	assert!(ctx.baseline.begin_barrier());
	assert!(Baseline::load(root.path()).get(&recorded.path).is_none());
	handle_incoming(&ctx, Message::Pong, &suppress, &pending, &writer, true)
		.await
		.unwrap();
	assert!(Baseline::load(root.path()).get(&recorded.path).is_some());

	// A rejected apply drops the path again, so it is never claimed.
	handle_incoming(
		&ctx,
		Message::ApplyFailed {
			path: recorded.path.clone(),
			reason: "permission denied".into(),
		},
		&suppress,
		&pending,
		&writer,
		true,
	)
	.await
	.unwrap();
	assert!(ctx.baseline.begin_barrier());
	ctx.baseline.commit_barrier();
	assert!(Baseline::load(root.path()).get(&recorded.path).is_none());
}

#[test]
fn identifies_precompressed_extensions_case_insensitively() {
	assert!(is_precompressed(Path::new("artifacts/release.TAR.GZ")));
	assert!(is_precompressed(Path::new("photo.JpG")));
	assert!(!is_precompressed(Path::new("src/data.json")));
	assert!(!is_precompressed(Path::new("archive.tar")));
}

#[test]
fn equality_fast_paths_require_matching_type_size_mode_content_and_link_target() {
	let root = TestDir::new("equal");
	fs::write(root.path().join("file"), b"content").unwrap();
	fs::set_permissions(root.path().join("file"), fs::Permissions::from_mode(0o640)).unwrap();
	fs::create_dir(root.path().join("dir")).unwrap();
	std::os::unix::fs::symlink("file", root.path().join("link")).unwrap();

	let mut file = file_entry("file", b"content");
	assert!(is_already_equal(root.path(), &file));
	file.mode = 0o750;
	assert!(!is_already_equal(root.path(), &file));
	file.mode = 0o640;
	file.size += 1;
	assert!(!is_already_equal(root.path(), &file));
	file.size -= 1;
	file.hash = [0; 32];
	file.mtime = 0;
	assert!(!is_already_equal(root.path(), &file));

	assert!(!is_already_equal(root.path(), &file_entry("missing", b"content")));
	assert!(!is_already_equal(root.path(), &kind_entry("file", EntryKind::Dir)));
	assert!(is_already_equal(root.path(), &kind_entry("dir", EntryKind::Dir)));

	let mut link = kind_entry("link", EntryKind::Symlink);
	link.link_target = Some(PathBuf::from("file"));
	assert!(is_already_equal(root.path(), &link));
	link.link_target = Some(PathBuf::from("other"));
	assert!(!is_already_equal(root.path(), &link));
	assert!(!is_already_equal(root.path(), &kind_entry("../escape", EntryKind::Dir)));
}

#[test]
fn send_boundary_filters_events_buffered_before_ignore_discovery() {
	let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
	let root = std::env::temp_dir().join(format!("synx-event-filter-test-{}-{nonce}", std::process::id()));
	fs::create_dir_all(&root).unwrap();
	fs::write(root.join(".gitignore"), "/ignored\n").unwrap();
	let ignores = IgnoreStack::from_manifest(&root, &[]);

	assert!(filter_outgoing_event(&root, &ignores, FsEvent::Modified(PathBuf::from("ignored")),).is_none());
	assert!(matches!(
		filter_outgoing_event(
			&root,
			&ignores,
			FsEvent::Renamed {
				from: PathBuf::from("visible"),
				to: PathBuf::from("ignored"),
			},
		),
		Some(FsEvent::Removed(path)) if path == Path::new("visible")
	));

	fs::remove_dir_all(root).unwrap();
}

#[test]
fn applies_file_directory_symlink_rename_and_delete_safely() {
	let root = TestDir::new("apply");
	let content = b"verified content";

	let dir = kind_entry("nested", EntryKind::Dir);
	apply_mkdir(root.path(), &dir).unwrap();
	assert!(root.path().join("nested").is_dir());

	let file = file_entry("nested/file.txt", content);
	apply_file_data(root.path(), &file, content).unwrap();
	assert_eq!(fs::read(root.path().join("nested/file.txt")).unwrap(), content);
	assert_eq!(
		fs::metadata(root.path().join("nested/file.txt"))
			.unwrap()
			.permissions()
			.mode() & 0o777,
		0o640
	);

	apply_rename(root.path(), Path::new("nested/file.txt"), Path::new("moved/file.txt")).unwrap();
	assert_eq!(fs::read(root.path().join("moved/file.txt")).unwrap(), content);

	let mut link = kind_entry("link", EntryKind::Symlink);
	link.link_target = Some(PathBuf::from("moved/file.txt"));
	apply_symlink(root.path(), &link).unwrap();
	assert_eq!(
		fs::read_link(root.path().join("link")).unwrap(),
		Path::new("moved/file.txt")
	);

	let suppress = Suppression::default();
	apply_delete(root.path(), Path::new("link"), &suppress).unwrap();
	apply_delete(root.path(), Path::new("moved"), &suppress).unwrap();
	apply_delete(root.path(), Path::new("missing"), &suppress).unwrap();
	assert!(!root.path().join("link").exists());
	assert!(!root.path().join("moved").exists());
}

#[test]
fn rejects_corrupt_wrong_kind_and_out_of_root_mutations() {
	let root = TestDir::new("confine");
	let outside = TestDir::new("outside");
	fs::write(outside.path().join("sentinel"), b"safe").unwrap();

	let valid = file_entry("file", b"good");
	assert!(apply_file_data(root.path(), &valid, b"evil").is_err());
	assert!(!root.path().join("file").exists());

	let mut wrong_kind = valid.clone();
	wrong_kind.kind = EntryKind::Dir;
	assert!(apply_file_data(root.path(), &wrong_kind, b"good").is_err());
	assert!(apply_mkdir(root.path(), &valid).is_err());
	assert!(apply_symlink(root.path(), &valid).is_err());

	let escape = file_entry("../outside", b"evil");
	assert!(apply_file_data(root.path(), &escape, b"evil").is_err());
	assert!(apply_delete(root.path(), Path::new("../outside"), &Suppression::default()).is_err());

	std::os::unix::fs::symlink(outside.path(), root.path().join("through-link")).unwrap();
	let through_link = file_entry("through-link/sentinel", b"evil");
	assert!(apply_file_data(root.path(), &through_link, b"evil").is_err());
	assert_eq!(fs::read(outside.path().join("sentinel")).unwrap(), b"safe");

	let mut missing_target = kind_entry("bad-link", EntryKind::Symlink);
	assert!(apply_symlink(root.path(), &missing_target).is_err());
	missing_target.link_target = Some(PathBuf::from("target"));
	apply_symlink(root.path(), &missing_target).unwrap();
	let as_dir = kind_entry("bad-link", EntryKind::Dir);
	assert!(apply_mkdir(root.path(), &as_dir).is_err());

	fs::create_dir(root.path().join("keep-dir")).unwrap();
	fs::write(root.path().join("keep-dir/sentinel"), b"safe").unwrap();
	let mut over_dir = kind_entry("keep-dir", EntryKind::Symlink);
	over_dir.link_target = Some(PathBuf::from("target"));
	assert!(apply_symlink(root.path(), &over_dir).is_err());
	assert_eq!(fs::read(root.path().join("keep-dir/sentinel")).unwrap(), b"safe");
}

#[test]
fn computes_and_applies_verified_deltas() {
	let root = TestDir::new("delta");
	let mut base = vec![b'a'; 32 * 1024];
	base.extend(vec![b'b'; 32 * 1024]);
	let mut updated = base.clone();
	updated.splice(1000..1010, b"0123456789".iter().copied());
	updated.extend_from_slice(b"tail");

	let signature = compute_signature(&base);
	let delta = compute_delta(&signature, &updated).unwrap();
	assert_eq!(apply_delta_mem(&base, &delta).unwrap(), updated);
	assert!(compute_delta(b"bad signature", &updated).is_err());
	assert!(apply_delta_mem(&base, b"bad delta").is_err());

	let path = root.path().join("data.bin");
	fs::write(&path, &base).unwrap();
	let entry = file_entry("data.bin", &updated);
	let base_hash = *blake3::hash(&base).as_bytes();
	apply_delta_to_file(root.path(), &entry, base_hash, &delta).unwrap();
	assert_eq!(fs::read(&path).unwrap(), updated);

	fs::write(&path, &base).unwrap();
	assert!(apply_delta_to_file(root.path(), &entry, [9; 32], &delta).is_err());
	assert_eq!(fs::read(&path).unwrap(), base);

	let mut wrong_result = entry.clone();
	wrong_result.hash = [8; 32];
	assert!(apply_delta_to_file(root.path(), &wrong_result, base_hash, &delta).is_err());
	assert_eq!(fs::read(&path).unwrap(), base);
}

#[tokio::test]
async fn chunked_receive_verifies_integrity_and_replaces_duplicate_starts() {
	let root = TestDir::new("chunks");
	let pending = Pending::default();
	let content = b"chunk one + chunk two";
	let entry = file_entry("nested/file", content);

	pending.start(root.path(), entry.clone()).await.unwrap();
	let first_tmp = pending
		.inner
		.lock()
		.await
		.get(Path::new("nested/file"))
		.unwrap()
		.tmp
		.clone();
	pending.start(root.path(), entry.clone()).await.unwrap();
	assert!(!first_tmp.exists());
	pending.chunk(&entry.path, &content[..8]).await.unwrap();
	pending.chunk(&entry.path, &content[8..]).await.unwrap();
	assert_eq!(
		pending.end(root.path(), &entry.path).await.unwrap(),
		Some(entry.clone())
	);
	assert_eq!(fs::read(root.path().join("nested/file")).unwrap(), content);
	assert!(pending.end(root.path(), Path::new("unknown")).await.unwrap().is_none());

	let original = b"keep me";
	fs::write(root.path().join("nested/file"), original).unwrap();
	pending.start(root.path(), entry.clone()).await.unwrap();
	pending.chunk(&entry.path, b"corrupt").await.unwrap();
	assert!(pending.end(root.path(), &entry.path).await.is_err());
	assert_eq!(fs::read(root.path().join("nested/file")).unwrap(), original);
	assert!(pending.chunk(Path::new("unknown"), b"ignored").await.is_ok());
}

#[tokio::test]
async fn sends_small_precompressed_large_and_vanished_files() {
	let root = TestDir::new("send");
	let small_content = b"small payload";
	let small = file_entry("small.txt", small_content);
	fs::write(root.path().join(&small.path), small_content).unwrap();
	let writer = Arc::new(Mutex::new(Vec::new()));
	assert_eq!(
		send_file(&writer, root.path(), &small, false).await.unwrap(),
		small_content.len() as u64
	);
	let wire = writer.lock().await.clone();
	match read_message(&mut wire.as_slice()).await.unwrap() {
		Message::FileData { entry, content } => {
			assert_eq!(entry, small);
			assert_eq!(content, small_content);
		}
		other => panic!("unexpected small-file message: {other:?}"),
	}

	let compressed_content = vec![b'x'; 4096];
	let compressed = file_entry("archive.gz", &compressed_content);
	fs::write(root.path().join(&compressed.path), &compressed_content).unwrap();
	let writer = Arc::new(Mutex::new(Vec::new()));
	send_file(&writer, root.path(), &compressed, true).await.unwrap();
	assert_eq!(writer.lock().await[4], 0, "pre-compressed files bypass zstd");

	let large_content = vec![0x5a; CHUNK_THRESHOLD];
	let large = file_entry("large.bin", &large_content);
	fs::write(root.path().join(&large.path), &large_content).unwrap();
	let writer = Arc::new(Mutex::new(Vec::new()));
	assert_eq!(
		send_file(&writer, root.path(), &large, false).await.unwrap(),
		CHUNK_THRESHOLD as u64
	);
	let wire = writer.lock().await.clone();
	let mut reader = wire.as_slice();
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::FileStart { total_size, .. } if total_size == CHUNK_THRESHOLD as u64
	));
	let mut rebuilt = Vec::new();
	loop {
		match read_message(&mut reader).await.unwrap() {
			Message::FileChunk { path, data } => {
				assert_eq!(path, large.path);
				rebuilt.extend(data);
			}
			Message::FileEnd { path } => {
				assert_eq!(path, large.path);
				break;
			}
			other => panic!("unexpected chunked message: {other:?}"),
		}
	}
	assert_eq!(rebuilt, large_content);

	let missing = file_entry("missing", b"gone");
	let writer = Arc::new(Mutex::new(Vec::new()));
	assert_eq!(send_file(&writer, root.path(), &missing, false).await.unwrap(), 0);
	assert!(writer.lock().await.is_empty());
	let directory = kind_entry("dir", EntryKind::Dir);
	assert!(send_file(&writer, root.path(), &directory, false).await.is_err());
}

#[test]
fn suppression_is_state_based_and_tracks_hashes_and_deletes() {
	let root = TestDir::new("suppress");
	let path = PathBuf::from("file");
	fs::write(root.path().join(&path), b"one").unwrap();
	let mtime = lstat_mtime_ns(&root.path().join(&path));
	let hash = *blake3::hash(b"one").as_bytes();
	let suppression = Suppression::default();

	let mode = fs::metadata(root.path().join(&path)).unwrap().permissions().mode();
	suppression.mark_set(path.clone(), mtime, hash, mode);
	assert_eq!(suppression.prior_hash(&path), Some(hash));
	assert!(suppression.is_echo(root.path(), &FsEvent::Modified(path.clone())));
	// A chmod keeps the mtime: only the recorded bits tell it from an echo.
	fs::set_permissions(root.path().join(&path), fs::Permissions::from_mode(mode ^ 0o100)).unwrap();
	assert!(!suppression.is_echo(root.path(), &FsEvent::Modified(path.clone())));
	fs::set_permissions(root.path().join(&path), fs::Permissions::from_mode(mode)).unwrap();

	set_mtime_ns(&root.path().join(&path), mtime + 1_000_000_000).unwrap();
	assert!(!suppression.is_echo(root.path(), &FsEvent::Modified(path.clone())));

	fs::remove_file(root.path().join(&path)).unwrap();
	suppression.mark_deleted(path.clone());
	assert!(suppression.is_recently_deleted(&path));
	assert!(suppression.is_echo(root.path(), &FsEvent::Removed(path.clone())));
	fs::write(root.path().join(&path), b"recreated").unwrap();
	assert!(!suppression.is_echo(root.path(), &FsEvent::Removed(path.clone())));

	suppression.mark_mtime(PathBuf::from("dir"), 1);
	assert_eq!(suppression.prior_hash(Path::new("dir")), None);
}

#[test]
fn observed_delete_guards_stale_creates_but_is_never_an_echo() {
	let root = TestDir::new("observed-del");
	let path = PathBuf::from("file");
	let suppression = Suppression::default();

	// Watcher-observed delete: stale-create guard engages, but the event
	// must NOT look like an echo — it still has to reach the peer.
	suppression.mark_observed_deleted(path.clone());
	assert!(suppression.is_recently_deleted(&path));
	assert!(!suppression.is_echo(root.path(), &FsEvent::Removed(path.clone())));

	// An applied delete stays echo-suppressible even when the watcher then
	// observes the unlink we caused.
	suppression.mark_deleted(path.clone());
	suppression.mark_observed_deleted(path.clone());
	assert!(suppression.is_echo(root.path(), &FsEvent::Removed(path)));
}

#[tokio::test]
async fn watcher_observed_delete_is_forwarded_to_peer() {
	// Regression: the watcher eagerly marks every Removed it emits (stale-
	// create guard). With a plain `mark_deleted` that mark made the very
	// same event pass `is_echo`, so real local deletes were silently
	// swallowed — on the agent (no reconcile sweep) they never reached the
	// client at all.
	let root = TestDir::new("observed-fwd");
	let suppress = Suppression::default();
	suppress.mark_observed_deleted(PathBuf::from("gone"));
	let writer = Arc::new(Mutex::new(Vec::new()));

	forward_local_events(
		root.path(),
		vec![FsEvent::Removed(PathBuf::from("gone"))],
		&writer,
		false,
		&suppress,
		false,
		&IgnoreStack::from_manifest(root.path(), &[]),
		&GitGate::default(),
		&LiveBaseline::disabled(),
	)
	.await
	.unwrap();

	let wire = writer.lock().await.clone();
	let mut reader = wire.as_slice();
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::Delete { path } if path == Path::new("gone")
	));
}

#[test]
fn coalesces_event_storms_and_maps_sync_directions() {
	let dir = TestDir::new("coalesce");
	// Disk state is ground truth for the Created…Removed pattern:
	// "ephemeral" is gone → dropped; "rewritten" exists (unlink+recreate
	// coalesced by FSEvents) → kept as Modified, never as a delete.
	fs::write(dir.0.join("kept"), b"x").unwrap();
	fs::write(dir.0.join("rewritten"), b"y").unwrap();
	let events = vec![
		FsEvent::Created(PathBuf::from("ephemeral")),
		FsEvent::Modified(PathBuf::from("ephemeral")),
		FsEvent::Removed(PathBuf::from("ephemeral")),
		FsEvent::Created(PathBuf::from("rewritten")),
		FsEvent::Removed(PathBuf::from("rewritten")),
		FsEvent::Created(PathBuf::from("kept")),
		FsEvent::Modified(PathBuf::from("kept")),
		FsEvent::Renamed {
			from: PathBuf::from("old"),
			to: PathBuf::from("new"),
		},
	];
	let result = coalesce(&dir.0, events);
	assert_eq!(result.len(), 3);
	assert!(matches!(&result[0], FsEvent::Modified(path) if path == Path::new("rewritten")));
	assert!(matches!(&result[1], FsEvent::Modified(path) if path == Path::new("kept")));
	assert!(matches!(&result[2], FsEvent::Renamed { from, to } if from == Path::new("old") && to == Path::new("new")));

	assert_eq!(directions(SyncMode::Both, true), (true, true));
	assert_eq!(directions(SyncMode::Both, false), (true, true));
	assert_eq!(directions(SyncMode::Push, true), (true, false));
	assert_eq!(directions(SyncMode::Push, false), (false, true));
	assert_eq!(directions(SyncMode::Pull, true), (false, true));
	assert_eq!(directions(SyncMode::Pull, false), (true, false));
	assert!(is_under_git(Path::new(".git")));
	assert!(is_under_git(Path::new(".git/objects/aa")));
	assert!(!is_under_git(Path::new("src/.git")));
	assert!(!is_under_git(Path::new(".github/workflows")));
	assert!(!is_under_git(Path::new("")));
}

#[test]
fn git_gate_detects_live_stale_and_deferred_work() {
	let root = TestDir::new("git-gate");
	fs::create_dir(root.path().join(".git")).unwrap();
	assert!(!git_busy(root.path(), &HashMap::new()));
	let marker = root.path().join(".git/MERGE_HEAD");
	fs::write(&marker, b"merge").unwrap();
	assert!(git_busy(root.path(), &HashMap::new()));

	let gate = GitGate::default();
	assert!(gate.busy(root.path()));
	fs::remove_file(&marker).unwrap();
	assert!(gate.busy(root.path()));
	gate.inner.lock().unwrap().last_busy = Some(Instant::now() - GIT_SETTLE);
	assert!(!gate.busy(root.path()));

	gate.defer_out(PathBuf::from(".git/index"));
	gate.defer_out(PathBuf::from(".git/index"));
	gate.defer_in(Message::Delete {
		path: PathBuf::from(".git/lock"),
	});
	assert!(gate.has_deferred());
	let (out, incoming) = gate.take_deferred();
	assert_eq!(out, vec![PathBuf::from(".git/index")]);
	assert!(matches!(incoming.as_slice(), [Message::Delete { path }] if path == Path::new(".git/lock")));
	assert!(!gate.has_deferred());

	// Teardown drains, never drops: a discarded `.git/` write is content the
	// peer already counts as delivered, so its next sync reads our missing
	// copy as a deletion and removes its own.
	fs::write(&marker, b"merge").unwrap();
	let closing = GitGate::default();
	assert!(closing.busy(root.path()));
	closing.defer_in(Message::Delete {
		path: PathBuf::from(".git/objects/ee/769543"),
	});
	closing.close();
	assert!(!closing.busy(root.path()));
	assert_eq!(closing.take_deferred().1.len(), 1);

	fs::write(&marker, b"stale").unwrap();
	fs::set_times(
		&marker,
		FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(601)),
	)
	.unwrap();
	assert!(!git_busy(root.path(), &HashMap::new()));
}

#[test]
fn git_gate_covers_operations_in_linked_worktrees() {
	// A commit in a linked worktree locks its index under
	// `.git/worktrees/<name>/`, inside the synced `.git/`.
	let root = TestDir::new("git-gate-worktree");
	let admin = root.path().join(".git/worktrees/review");
	fs::create_dir_all(&admin).unwrap();
	assert!(!git_busy(root.path(), &HashMap::new()));
	let lock = admin.join("index.lock");
	fs::write(&lock, b"lock").unwrap();
	assert!(git_busy(root.path(), &HashMap::new()));

	fs::set_times(
		&lock,
		FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(601)),
	)
	.unwrap();
	assert!(!git_busy(root.path(), &HashMap::new()));
}

#[tokio::test]
async fn sequencer_state_applied_for_the_peer_never_arms_the_git_gate() {
	let root = TestDir::new("git-gate-applied");
	let rebase = root.path().join(".git/rebase-merge");
	fs::create_dir_all(&rebase).unwrap();
	// An empty sequencer directory records no git step.
	assert!(!git_busy(root.path(), &HashMap::new()));

	// A rebase the peer stopped long ago, mirrored here: the children carry
	// the sender's old mtimes, the directory a fresh one from our writes.
	let stopped = SystemTime::now() - Duration::from_secs(2 * 3600);
	for name in ["head-name", "message"] {
		let child = rebase.join(name);
		fs::write(&child, name).unwrap();
		fs::set_times(&child, FileTimes::new().set_modified(stopped)).unwrap();
	}
	assert!(!git_busy(root.path(), &HashMap::new()));

	// Replaying the peer's finish into it churns the directory. The gate
	// must stay open so the rest of that finish lands now, not one
	// `STALE_AFTER` per op later.
	let ctx = session_ctx(root.path());
	let suppress = Suppression::default();
	let pending = Pending::default();
	let writer = Arc::new(Mutex::new(Vec::new()));
	for msg in [
		Message::FileData {
			entry: file_entry(".git/rebase-merge/done", b"done"),
			content: b"done".to_vec(),
		},
		Message::Delete {
			path: PathBuf::from(".git/rebase-merge/message"),
		},
		Message::FileData {
			entry: file_entry(".git/index", b"finished"),
			content: b"finished".to_vec(),
		},
	] {
		handle_incoming(&ctx, msg, &suppress, &pending, &writer, true)
			.await
			.unwrap();
	}
	assert!(!ctx.gate.has_deferred());
	assert_eq!(fs::read(root.path().join(".git/index")).unwrap(), b"finished");

	// A git step here writes a child with a current mtime: busy again.
	fs::write(rebase.join("msgnum"), b"41").unwrap();
	assert!(git_busy(root.path(), &HashMap::new()));
}

#[tokio::test]
async fn handles_live_incoming_mutations_requests_and_guards() {
	let root = TestDir::new("incoming");
	fs::write(root.path().join(".gitignore"), "/ignored\n").unwrap();
	let ctx = session_ctx(root.path());
	let suppress = Suppression::default();
	let pending = Pending::default();
	let writer = Arc::new(Mutex::new(Vec::new()));

	let skipped = file_entry("disabled", b"no");
	handle_incoming(
		&ctx,
		Message::FileData {
			entry: skipped,
			content: b"no".to_vec(),
		},
		&suppress,
		&pending,
		&writer,
		false,
	)
	.await
	.unwrap();
	assert!(!root.path().join("disabled").exists());

	let file = file_entry("file", b"content");
	for _ in 0..2 {
		handle_incoming(
			&ctx,
			Message::FileData {
				entry: file.clone(),
				content: b"content".to_vec(),
			},
			&suppress,
			&pending,
			&writer,
			true,
		)
		.await
		.unwrap();
	}
	assert_eq!(fs::read(root.path().join("file")).unwrap(), b"content");

	let ignored = file_entry("ignored", b"secret");
	handle_incoming(
		&ctx,
		Message::FileData {
			entry: ignored,
			content: b"secret".to_vec(),
		},
		&suppress,
		&pending,
		&writer,
		true,
	)
	.await
	.unwrap();
	assert!(!root.path().join("ignored").exists());

	suppress.mark_deleted(PathBuf::from("stale"));
	let stale = file_entry("stale", b"old");
	handle_incoming(
		&ctx,
		Message::FileData {
			entry: stale,
			content: b"old".to_vec(),
		},
		&suppress,
		&pending,
		&writer,
		true,
	)
	.await
	.unwrap();
	assert!(!root.path().join("stale").exists());

	let directory = kind_entry("dir", EntryKind::Dir);
	for _ in 0..2 {
		handle_incoming(
			&ctx,
			Message::MkDir {
				entry: directory.clone(),
			},
			&suppress,
			&pending,
			&writer,
			true,
		)
		.await
		.unwrap();
	}
	let mut link = kind_entry("link", EntryKind::Symlink);
	link.link_target = Some(PathBuf::from("file"));
	for _ in 0..2 {
		handle_incoming(
			&ctx,
			Message::MkSymlink { entry: link.clone() },
			&suppress,
			&pending,
			&writer,
			true,
		)
		.await
		.unwrap();
	}

	handle_incoming(
		&ctx,
		Message::Touch {
			path: PathBuf::from("file"),
			mtime: 1_710_000_000_000_000_000,
			mode: 0o600,
		},
		&suppress,
		&pending,
		&writer,
		true,
	)
	.await
	.unwrap();
	assert_eq!(
		fs::metadata(root.path().join("file")).unwrap().permissions().mode() & 0o777,
		0o600
	);
	handle_incoming(
		&ctx,
		Message::Touch {
			path: PathBuf::from("missing"),
			mtime: 0,
			mode: 0o600,
		},
		&suppress,
		&pending,
		&writer,
		true,
	)
	.await
	.unwrap();
	assert!(handle_incoming(
		&ctx,
		Message::Touch {
			path: PathBuf::from("dir"),
			mtime: 0,
			mode: 0o600,
		},
		&suppress,
		&pending,
		&writer,
		true,
	)
	.await
	.is_err());

	let chunked = file_entry("chunked", b"two chunks");
	handle_incoming(
		&ctx,
		Message::FileStart {
			entry: chunked.clone(),
			total_size: chunked.size,
		},
		&suppress,
		&pending,
		&writer,
		true,
	)
	.await
	.unwrap();
	for data in [b"two ".as_slice(), b"chunks".as_slice()] {
		handle_incoming(
			&ctx,
			Message::FileChunk {
				path: chunked.path.clone(),
				data: data.to_vec(),
			},
			&suppress,
			&pending,
			&writer,
			true,
		)
		.await
		.unwrap();
	}
	handle_incoming(
		&ctx,
		Message::FileEnd {
			path: chunked.path.clone(),
		},
		&suppress,
		&pending,
		&writer,
		true,
	)
	.await
	.unwrap();
	assert_eq!(fs::read(root.path().join("chunked")).unwrap(), b"two chunks");

	handle_incoming(
		&ctx,
		Message::Rename {
			from: PathBuf::from("chunked"),
			to: PathBuf::from("renamed"),
		},
		&suppress,
		&pending,
		&writer,
		true,
	)
	.await
	.unwrap();
	handle_incoming(
		&ctx,
		Message::Delete {
			path: PathBuf::from("renamed"),
		},
		&suppress,
		&pending,
		&writer,
		true,
	)
	.await
	.unwrap();
	assert!(!root.path().join("renamed").exists());

	for path in ["file", "dir", "link", "missing", "ignored"] {
		handle_incoming(
			&ctx,
			Message::FileGet {
				path: PathBuf::from(path),
			},
			&suppress,
			&pending,
			&writer,
			true,
		)
		.await
		.unwrap();
	}
	handle_incoming(&ctx, Message::Ping, &suppress, &pending, &writer, true)
		.await
		.unwrap();
	handle_incoming(&ctx, Message::Pong, &suppress, &pending, &writer, true)
		.await
		.unwrap();
	handle_incoming(
		&ctx,
		Message::Error("remote failure".into()),
		&suppress,
		&pending,
		&writer,
		true,
	)
	.await
	.unwrap();

	let wire = writer.lock().await.clone();
	let mut reader = wire.as_slice();
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::FileData { entry, content }
			if entry.path == Path::new("file") && content == b"content"
	));
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::MkDir { entry } if entry.path == Path::new("dir")
	));
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::MkSymlink { entry } if entry.path == Path::new("link")
	));
	assert!(matches!(read_message(&mut reader).await.unwrap(), Message::Pong));
	assert!(reader.is_empty());

	fs::create_dir(root.path().join(".git")).unwrap();
	fs::write(root.path().join(".git/MERGE_HEAD"), b"busy").unwrap();
	handle_incoming(
		&ctx,
		Message::Delete {
			path: PathBuf::from(".git/index"),
		},
		&suppress,
		&pending,
		&writer,
		true,
	)
	.await
	.unwrap();
	assert!(ctx.gate.has_deferred());
}

#[tokio::test]
async fn forwards_local_events_with_dedup_filtering_and_type_messages() {
	let root = TestDir::new("forward");
	fs::write(root.path().join(".gitignore"), "/ignored\n").unwrap();
	fs::write(root.path().join("file"), b"body").unwrap();
	fs::create_dir(root.path().join("dir")).unwrap();
	std::os::unix::fs::symlink("file", root.path().join("link")).unwrap();
	fs::write(root.path().join("renamed"), b"moved").unwrap();
	fs::write(root.path().join("touch"), b"same").unwrap();
	fs::write(root.path().join("echo"), b"echo").unwrap();
	fs::write(root.path().join("ignored"), b"hidden").unwrap();
	// Exists on disk: a `Removed` for it must be grounded to Modified,
	// never forwarded as a delete (the unlink+recreate FSEvents case).
	fs::write(root.path().join("zombie"), b"alive").unwrap();

	let ignores = IgnoreStack::from_manifest(root.path(), &[]);
	let suppress = Suppression::default();
	let touch_entry = build_entry(root.path(), Path::new("touch")).unwrap().unwrap();
	suppress.mark_set(PathBuf::from("touch"), 0, touch_entry.hash, touch_entry.mode);
	let echo_entry = build_entry(root.path(), Path::new("echo")).unwrap().unwrap();
	suppress.mark_set(
		PathBuf::from("echo"),
		echo_entry.mtime,
		echo_entry.hash,
		echo_entry.mode,
	);
	let writer = Arc::new(Mutex::new(Vec::new()));

	forward_local_events(
		root.path(),
		vec![
			FsEvent::Created(PathBuf::from("file")),
			FsEvent::Modified(PathBuf::from("missing")),
			FsEvent::Created(PathBuf::from("dir")),
			FsEvent::Created(PathBuf::from("link")),
			FsEvent::Removed(PathBuf::from("gone")),
			FsEvent::Removed(PathBuf::from("zombie")),
			FsEvent::Renamed {
				from: PathBuf::from("old"),
				to: PathBuf::from("renamed"),
			},
			FsEvent::Modified(PathBuf::from("touch")),
			FsEvent::Modified(PathBuf::from("echo")),
			FsEvent::Modified(PathBuf::from("ignored")),
		],
		&writer,
		false,
		&suppress,
		false,
		&ignores,
		&GitGate::default(),
		&LiveBaseline::disabled(),
	)
	.await
	.unwrap();

	let wire = writer.lock().await.clone();
	let mut reader = wire.as_slice();
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::FileData { entry, content }
			if entry.path == Path::new("file") && content == b"body"
	));
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::Delete { path } if path == Path::new("missing")
	));
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::MkDir { entry } if entry.path == Path::new("dir")
	));
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::MkSymlink { entry } if entry.path == Path::new("link")
	));
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::Delete { path } if path == Path::new("gone")
	));
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::FileData { entry, content }
			if entry.path == Path::new("zombie") && content == b"alive"
	));
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::Rename { from, to }
			if from == Path::new("old") && to == Path::new("renamed")
	));
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::FileData { entry, content }
			if entry.path == Path::new("renamed") && content == b"moved"
	));
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::Touch { path, .. } if path == Path::new("touch")
	));
	assert!(reader.is_empty());
}

#[tokio::test]
async fn a_local_permission_change_is_forwarded_not_taken_for_an_echo() {
	// The usual way a script is born: written, sent to the peer, then
	// `chmod +x` seconds later. chmod moves no mtime, so an echo check on
	// mtime alone took it for our own write and dropped it — the peer kept
	// the file non-executable, and git there reports a mode change.
	let root = TestDir::new("chmod-forward");
	let script = root.path().join("script");
	fs::write(&script, b"#!/bin/sh\n").unwrap();
	fs::set_permissions(&script, fs::Permissions::from_mode(0o644)).unwrap();
	let ignores = IgnoreStack::from_manifest(root.path(), &[]);
	let suppress = Suppression::default();
	let gate = GitGate::default();
	let baseline = LiveBaseline::disabled();
	let writer = Arc::new(Mutex::new(Vec::new()));
	let forward = |event: FsEvent| {
		forward_local_events(
			root.path(),
			vec![event],
			&writer,
			false,
			&suppress,
			false,
			&ignores,
			&gate,
			&baseline,
		)
	};

	forward(FsEvent::Created(PathBuf::from("script"))).await.unwrap();
	fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
	forward(FsEvent::Modified(PathBuf::from("script"))).await.unwrap();

	let wire = writer.lock().await.clone();
	let mut reader = wire.as_slice();
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::FileData { entry, .. } if entry.mode & 0o777 == 0o644
	));
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::Touch { path, mode, .. } if path == Path::new("script") && mode & 0o777 == 0o755
	));
	assert!(reader.is_empty());
}

#[tokio::test]
async fn an_incoming_permission_change_lands_on_unchanged_content() {
	// A peer's chmod changes no byte and no mtime: what arrives is the same
	// content with new permission bits. Deduplicated as already equal, the
	// bits never land here.
	let root = TestDir::new("incoming-mode");
	let ctx = session_ctx(root.path());
	let mut script = file_entry("script", b"#!/bin/sh\n");
	script.mode = 0o644;
	apply_file_data(root.path(), &script, b"#!/bin/sh\n").unwrap();

	script.mode = 0o755;
	handle_incoming(
		&ctx,
		Message::FileData {
			entry: script,
			content: b"#!/bin/sh\n".to_vec(),
		},
		&Suppression::default(),
		&Pending::default(),
		&Arc::new(Mutex::new(Vec::new())),
		true,
	)
	.await
	.unwrap();

	let mode = fs::metadata(root.path().join("script")).unwrap().permissions().mode();
	assert_eq!(mode & 0o777, 0o755);
}

#[tokio::test]
async fn reconcile_sweep_catches_watcher_misses() {
	let root = TestDir::new("reconcile");
	fs::write(root.path().join("same"), b"same").unwrap();
	fs::write(root.path().join("changed"), b"v1").unwrap();
	fs::write(root.path().join("deleted"), b"x").unwrap();
	let mut converged = HashMap::new();
	for name in ["same", "changed", "deleted"] {
		let e = build_entry(root.path(), Path::new(name)).unwrap().unwrap();
		converged.insert(e.path.clone(), e);
	}
	let baseline = LiveBaseline::seed(
		root.path().to_path_buf(),
		converged,
		&crate::baseline::Baseline::default(),
	);

	// Diverge exactly like a git checkout would: unlink+recreate one
	// file, delete one, add one — with no watcher events at all.
	fs::remove_file(root.path().join("changed")).unwrap();
	fs::write(root.path().join("changed"), b"v2").unwrap();
	fs::remove_file(root.path().join("deleted")).unwrap();
	fs::write(root.path().join("added"), b"new").unwrap();

	let cache = Arc::new(StdMutex::new(HashCache::load(root.path())));
	let events = reconcile_sweep(root.path(), &baseline, &cache, &GitGate::default())
		.await
		.unwrap()
		.expect("swept");

	let mut paths: Vec<&Path> = events
		.iter()
		.map(|e| match e {
			FsEvent::Created(p) | FsEvent::Modified(p) | FsEvent::Removed(p) => p.as_path(),
			_ => panic!("unexpected rename in sweep"),
		})
		.collect();
	paths.sort();
	assert_eq!(
		paths,
		vec![Path::new("added"), Path::new("changed"), Path::new("deleted")]
	);
	// The rewritten file must surface as Modified (alive on disk),
	// never as a delete — that inversion was the remote-data-loss bug.
	assert!(events
		.iter()
		.find(|e| matches!(e, FsEvent::Modified(p) if p == Path::new("changed")))
		.is_some());
	assert!(events
		.iter()
		.find(|e| matches!(e, FsEvent::Removed(p) if p == Path::new("deleted")))
		.is_some());

	// Not swept while git is mid-operation: the walk excludes `.git/` and
	// would misreport those paths as deleted. The caller must learn that
	// nothing was checked, or the activity that asked for the sweep is
	// consumed and the divergence waits for the next unrelated change.
	fs::create_dir(root.path().join(".git")).unwrap();
	fs::write(root.path().join(".git/MERGE_HEAD"), b"busy").unwrap();
	assert!(reconcile_sweep(root.path(), &baseline, &cache, &GitGate::default())
		.await
		.unwrap()
		.is_none());
	let ctx = SessionCtx {
		root: root.path().to_path_buf(),
		mode: SyncMode::Both,
		compress: false,
		is_client: true,
		ignores: Arc::new(IgnoreStack::from_manifest(root.path(), &[])),
		gate: GitGate::default(),
		baseline: baseline.clone(),
	};
	let writer = Arc::new(Mutex::new(Vec::new()));
	let suppress = Suppression::default();
	assert!(!run_reconcile_sweep(&ctx, &writer, &suppress, &cache).await.unwrap());
	assert!(writer.lock().await.is_empty());

	// Once git settles the same divergence is swept and forwarded. (A fresh
	// gate: the one above holds its `GIT_SETTLE` hysteresis.)
	fs::remove_file(root.path().join(".git/MERGE_HEAD")).unwrap();
	let ctx = SessionCtx {
		gate: GitGate::default(),
		..ctx
	};
	assert!(run_reconcile_sweep(&ctx, &writer, &suppress, &cache).await.unwrap());
	assert!(!writer.lock().await.is_empty());

	// Nothing to diff against without a baseline (first run): swept, empty.
	let empty = reconcile_sweep(root.path(), &LiveBaseline::disabled(), &cache, &GitGate::default())
		.await
		.unwrap();
	assert_eq!(empty, Some(Vec::new()));
}
#[tokio::test]
async fn defers_only_git_events_while_repository_is_busy() {
	let root = TestDir::new("forward-git");
	fs::create_dir(root.path().join(".git")).unwrap();
	fs::write(root.path().join(".git/MERGE_HEAD"), b"busy").unwrap();
	fs::write(root.path().join("normal"), b"send").unwrap();
	let ignores = IgnoreStack::from_manifest(root.path(), &[]);
	let gate = GitGate::default();
	let writer = Arc::new(Mutex::new(Vec::new()));

	forward_local_events(
		root.path(),
		vec![
			FsEvent::Modified(PathBuf::from(".git/index")),
			FsEvent::Modified(PathBuf::from("normal")),
		],
		&writer,
		false,
		&Suppression::default(),
		false,
		&ignores,
		&gate,
		&LiveBaseline::disabled(),
	)
	.await
	.unwrap();

	let wire = writer.lock().await.clone();
	let mut reader = wire.as_slice();
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::FileData { entry, content }
			if entry.path == Path::new("normal") && content == b"send"
	));
	assert!(reader.is_empty());
	let (deferred, _) = gate.take_deferred();
	assert_eq!(deferred, vec![PathBuf::from(".git/index")]);
}

#[tokio::test]
async fn replay_keeps_what_the_local_git_operation_wrote() {
	let root = TestDir::new("replay-superseded");
	fs::create_dir(root.path().join(".git")).unwrap();
	fs::write(root.path().join(".git/index"), b"rebased").unwrap();
	let ctx = session_ctx(root.path());
	let suppress = Suppression::default();
	let pending = Pending::default();
	let writer = Arc::new(Mutex::new(Vec::new()));
	let stale_index = || Message::FileData {
		entry: file_entry(".git/index", b"stale"),
		content: b"stale".to_vec(),
	};

	// While our rebase ran, the peer refreshed its pre-rebase index and
	// fetched an object; both queued behind the gate, then a barrier.
	ctx.gate.defer_out(PathBuf::from(".git/index"));
	ctx.gate.defer_in(stale_index());
	ctx.gate.defer_in(Message::FileData {
		entry: file_entry(".git/objects/aa/bb", b"blob"),
		content: b"blob".to_vec(),
	});
	ctx.gate.defer_in(Message::Ping);
	replay_deferred(&ctx, &suppress, &pending, &writer, true, true)
		.await
		.unwrap();

	assert_eq!(fs::read(root.path().join(".git/index")).unwrap(), b"rebased");
	assert_eq!(fs::read(root.path().join(".git/objects/aa/bb")).unwrap(), b"blob");
	let wire = writer.lock().await.clone();
	let mut reader = wire.as_slice();
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::FileData { entry, content }
			if entry.path == Path::new(".git/index") && content == b"rebased"
	));
	// The peer recorded its index as converged when it sent it.
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::ApplyFailed { path, .. } if path == Path::new(".git/index")
	));
	assert!(matches!(read_message(&mut reader).await.unwrap(), Message::Pong));
	assert!(reader.is_empty());

	// A side that doesn't send has nothing to defend: the peer's copy wins.
	ctx.gate.defer_out(PathBuf::from(".git/index"));
	ctx.gate.defer_in(stale_index());
	replay_deferred(&ctx, &suppress, &pending, &writer, false, true)
		.await
		.unwrap();
	assert_eq!(fs::read(root.path().join(".git/index")).unwrap(), b"stale");
	assert_eq!(writer.lock().await.len(), wire.len());
}

#[tokio::test]
async fn live_loop_replies_and_keeps_running_after_per_operation_errors() {
	let root = TestDir::new("live-loop");
	let ignores = Arc::new(IgnoreStack::from_manifest(root.path(), &[]));
	let ignore_state = Arc::new(std::sync::OnceLock::new());
	assert!(ignore_state.set(ignores.clone()).is_ok());
	let watcher = watcher::spawn(root.path().to_path_buf(), Suppression::default(), ignore_state).unwrap();
	let bad = file_entry("bad", b"expected");
	let mut input = Vec::new();
	for message in [
		Message::Ping,
		Message::FileData {
			entry: bad,
			content: b"wrong".to_vec(),
		},
		Message::Bye,
	] {
		write_message(&mut input, &message, false).await.unwrap();
	}
	let writer = Arc::new(Mutex::new(Vec::new()));
	let ctx = SessionCtx {
		root: root.path().to_path_buf(),
		mode: SyncMode::Both,
		compress: false,
		is_client: false,
		ignores,
		gate: GitGate::default(),
		baseline: LiveBaseline::disabled(),
	};
	live_loop(
		ctx,
		std::io::Cursor::new(input),
		writer.clone(),
		Suppression::default(),
		Pending::default(),
		watcher,
		None,
	)
	.await
	.unwrap();

	let wire = writer.lock().await.clone();
	let mut reader = wire.as_slice();
	assert!(matches!(read_message(&mut reader).await.unwrap(), Message::Pong));
	// The failure names the path so the sender can un-record it.
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::ApplyFailed { path, reason } if path == Path::new("bad") && reason.contains("content mismatch")
	));
	assert!(reader.is_empty());
	assert!(!root.path().join("bad").exists());
}

#[tokio::test]
async fn live_loop_never_lets_queued_peer_git_writes_overwrite_a_local_operation() {
	let root = TestDir::new("live-loop-git");
	fs::create_dir(root.path().join(".git")).unwrap();
	fs::write(root.path().join(".git/index"), b"rebased").unwrap();
	let ignores = Arc::new(IgnoreStack::from_manifest(root.path(), &[]));
	let ignore_state = Arc::new(std::sync::OnceLock::new());
	assert!(ignore_state.set(ignores.clone()).is_ok());
	let watcher = watcher::spawn(root.path().to_path_buf(), Suppression::default(), ignore_state).unwrap();
	// The session ends with the gate still holding the peer's stale index.
	// Whether the settle replay or teardown reaches it first, it must not
	// land on what our rebase wrote.
	let gate = GitGate::default();
	gate.defer_out(PathBuf::from(".git/index"));
	gate.defer_in(Message::FileData {
		entry: file_entry(".git/index", b"stale"),
		content: b"stale".to_vec(),
	});
	let mut input = Vec::new();
	write_message(&mut input, &Message::Bye, false).await.unwrap();
	let writer = Arc::new(Mutex::new(Vec::new()));
	let ctx = SessionCtx {
		root: root.path().to_path_buf(),
		mode: SyncMode::Both,
		compress: false,
		is_client: false,
		ignores,
		gate,
		baseline: LiveBaseline::disabled(),
	};
	live_loop(
		ctx,
		std::io::Cursor::new(input),
		writer.clone(),
		Suppression::default(),
		Pending::default(),
		watcher,
		None,
	)
	.await
	.unwrap();

	assert_eq!(fs::read(root.path().join(".git/index")).unwrap(), b"rebased");
	let wire = writer.lock().await.clone();
	let mut reader = wire.as_slice();
	let mut rejected = false;
	while !reader.is_empty() {
		if let Message::ApplyFailed { path, .. } = read_message(&mut reader).await.unwrap() {
			rejected |= path == Path::new(".git/index");
		}
	}
	assert!(rejected);
}

/// A branch ref the client sent at `base`, moved on by a commit while a long
/// transfer held the queued local events, plus `lib.rs`, unchanged here.
fn stale_copy_ctx(root: &Path) -> SessionCtx {
	fs::create_dir_all(root.join(".git/refs/heads")).unwrap();
	fs::write(root.join(".git/refs/heads/topic"), b"commit\n").unwrap();
	fs::write(root.join("lib.rs"), b"old").unwrap();
	let mut ctx = session_ctx(root);
	ctx.baseline = LiveBaseline::seed(
		root.to_path_buf(),
		HashMap::from([
			(
				PathBuf::from(".git/refs/heads/topic"),
				file_entry(".git/refs/heads/topic", b"base\n"),
			),
			(PathBuf::from("lib.rs"), file_entry("lib.rs", b"old")),
		]),
		&Baseline::default(),
	);
	ctx
}

#[tokio::test]
async fn a_stale_peer_copy_never_overwrites_a_newer_local_change() {
	let root = TestDir::new("stale-copy");
	let ctx = stale_copy_ctx(root.path());
	let rel = PathBuf::from(".git/refs/heads/topic");
	let stale = file_entry(".git/refs/heads/topic", b"base\n");
	let suppress = Suppression::default();
	let pending = Pending::default();
	let writer = Arc::new(Mutex::new(Vec::new()));

	for msg in [
		Message::FileData {
			entry: stale.clone(),
			content: b"base\n".to_vec(),
		},
		Message::FileStart {
			entry: stale.clone(),
			total_size: stale.size,
		},
	] {
		let err = handle_incoming(&ctx, msg, &suppress, &pending, &writer, true)
			.await
			.unwrap_err();
		assert!(err.to_string().contains("stale copy"), "{err}");
	}
	handle_incoming(
		&ctx,
		Message::FileEnd { path: rel.clone() },
		&suppress,
		&pending,
		&writer,
		true,
	)
	.await
	.unwrap();
	assert_eq!(fs::read(root.path().join(&rel)).unwrap(), b"commit\n");
	// No echo mark either: it would make the queued commit look like our
	// own write and drop it, so the old ref won on both sides.
	assert!(!suppress.is_echo(root.path(), &FsEvent::Modified(rel)));

	// A real peer change never matches the baseline and still lands.
	handle_incoming(
		&ctx,
		Message::FileData {
			entry: file_entry("lib.rs", b"new"),
			content: b"new".to_vec(),
		},
		&suppress,
		&pending,
		&writer,
		true,
	)
	.await
	.unwrap();
	assert_eq!(fs::read(root.path().join("lib.rs")).unwrap(), b"new");
}

#[tokio::test]
async fn live_loop_tells_the_peer_its_stale_copy_did_not_land() {
	let root = TestDir::new("live-loop-stale");
	let ctx = stale_copy_ctx(root.path());
	let ignore_state = Arc::new(std::sync::OnceLock::new());
	assert!(ignore_state.set(ctx.ignores.clone()).is_ok());
	let watcher = watcher::spawn(root.path().to_path_buf(), Suppression::default(), ignore_state).unwrap();
	let mut input = Vec::new();
	for message in [
		Message::FileData {
			entry: file_entry(".git/refs/heads/topic", b"base\n"),
			content: b"base\n".to_vec(),
		},
		Message::Bye,
	] {
		write_message(&mut input, &message, false).await.unwrap();
	}
	let writer = Arc::new(Mutex::new(Vec::new()));
	live_loop(
		ctx,
		std::io::Cursor::new(input),
		writer.clone(),
		Suppression::default(),
		Pending::default(),
		watcher,
		None,
	)
	.await
	.unwrap();

	assert_eq!(
		fs::read(root.path().join(".git/refs/heads/topic")).unwrap(),
		b"commit\n"
	);
	let wire = writer.lock().await.clone();
	let mut reader = wire.as_slice();
	let mut refused = false;
	while !reader.is_empty() {
		if let Message::ApplyFailed { path, reason } = read_message(&mut reader).await.unwrap() {
			refused |= path == Path::new(".git/refs/heads/topic") && reason.contains("stale copy");
		}
	}
	assert!(refused);
}

#[tokio::test]
async fn live_loop_keeps_a_changed_local_file_the_peer_deleted() {
	// `topic` changed here since the converged state and the change has not
	// gone out; `lib.rs` is still what both sides last agreed on.
	let root = TestDir::new("live-loop-delete");
	let ctx = stale_copy_ctx(root.path());
	let ignore_state = Arc::new(std::sync::OnceLock::new());
	assert!(ignore_state.set(ctx.ignores.clone()).is_ok());
	let watcher = watcher::spawn(root.path().to_path_buf(), Suppression::default(), ignore_state).unwrap();
	let mut input = Vec::new();
	for message in [
		Message::Delete {
			path: PathBuf::from(".git/refs/heads/topic"),
		},
		Message::Delete {
			path: PathBuf::from("lib.rs"),
		},
		Message::Bye,
	] {
		write_message(&mut input, &message, false).await.unwrap();
	}
	let writer = Arc::new(Mutex::new(Vec::new()));
	live_loop(
		ctx,
		std::io::Cursor::new(input),
		writer.clone(),
		Suppression::default(),
		Pending::default(),
		watcher,
		None,
	)
	.await
	.unwrap();

	assert_eq!(
		fs::read(root.path().join(".git/refs/heads/topic")).unwrap(),
		b"commit\n"
	);
	// An unchanged copy still follows the peer's delete.
	assert!(!root.path().join("lib.rs").exists());
	let wire = writer.lock().await.clone();
	let mut reader = wire.as_slice();
	let mut refused = Vec::new();
	while !reader.is_empty() {
		if let Message::ApplyFailed { path, reason } = read_message(&mut reader).await.unwrap() {
			assert!(reason.contains("keeping ours"), "{reason}");
			refused.push(path);
		}
	}
	assert_eq!(refused, [PathBuf::from(".git/refs/heads/topic")]);
}

#[tokio::test]
async fn live_loop_spares_unsent_files_in_a_directory_the_peer_deleted() {
	let root = TestDir::new("live-loop-delete-dir");
	for dir in ["pkg/sub", "gone/sub"] {
		fs::create_dir_all(root.path().join(dir)).unwrap();
	}
	fs::write(root.path().join("pkg/same"), b"converged").unwrap();
	fs::write(root.path().join("pkg/sub/same"), b"converged").unwrap();
	fs::write(root.path().join("pkg/changed"), b"edited here").unwrap();
	fs::write(root.path().join("pkg/new"), b"never sent").unwrap();
	fs::write(root.path().join("gone/sub/same"), b"converged").unwrap();
	let mut ctx = session_ctx(root.path());
	let converged = [
		kind_entry("pkg", EntryKind::Dir),
		kind_entry("pkg/sub", EntryKind::Dir),
		file_entry("pkg/same", b"converged"),
		file_entry("pkg/sub/same", b"converged"),
		file_entry("pkg/changed", b"as last synced"),
		kind_entry("gone", EntryKind::Dir),
		kind_entry("gone/sub", EntryKind::Dir),
		file_entry("gone/sub/same", b"converged"),
	]
	.map(|entry| (entry.path.clone(), entry));
	ctx.baseline = LiveBaseline::seed(
		root.path().to_path_buf(),
		HashMap::from(converged),
		&Baseline::default(),
	);
	let ignore_state = Arc::new(std::sync::OnceLock::new());
	assert!(ignore_state.set(ctx.ignores.clone()).is_ok());
	let watcher = watcher::spawn(root.path().to_path_buf(), Suppression::default(), ignore_state).unwrap();
	let mut input = Vec::new();
	for message in [
		Message::Delete {
			path: PathBuf::from("pkg"),
		},
		Message::Delete {
			path: PathBuf::from("gone"),
		},
		Message::Bye,
	] {
		write_message(&mut input, &message, false).await.unwrap();
	}
	let writer = Arc::new(Mutex::new(Vec::new()));
	live_loop(
		ctx,
		std::io::Cursor::new(input),
		writer.clone(),
		Suppression::default(),
		Pending::default(),
		watcher,
		None,
	)
	.await
	.unwrap();

	// The edited file and the one the peer never saw stay; what was still
	// the converged copy follows the delete.
	assert_eq!(fs::read(root.path().join("pkg/changed")).unwrap(), b"edited here");
	assert_eq!(fs::read(root.path().join("pkg/new")).unwrap(), b"never sent");
	assert!(!root.path().join("pkg/same").exists());
	assert!(!root.path().join("pkg/sub").exists());
	// Nothing unsent beneath it: the whole tree goes.
	assert!(!root.path().join("gone").exists());
	let wire = writer.lock().await.clone();
	let mut reader = wire.as_slice();
	let mut refused = Vec::new();
	while !reader.is_empty() {
		if let Message::ApplyFailed { path, reason } = read_message(&mut reader).await.unwrap() {
			assert!(reason.contains("keeping ours"), "{reason}");
			refused.push(path);
		}
	}
	assert_eq!(refused, [PathBuf::from("pkg")]);
}

#[tokio::test]
async fn content_the_baseline_already_holds_goes_out_as_a_touch() {
	// git "freshens" a pack it reuses an object from: a new mtime over the
	// same bytes, long after any suppression record of it has lapsed.
	let root = TestDir::new("freshen");
	let rel = ".git/objects/pack/pack-1.pack";
	fs::create_dir_all(root.path().join(".git/objects/pack")).unwrap();
	fs::write(root.path().join(rel), b"pack bytes").unwrap();
	let on_disk = build_entry(root.path(), Path::new(rel)).unwrap().unwrap();
	let baseline = LiveBaseline::seed(
		root.path().to_path_buf(),
		HashMap::from([(on_disk.path.clone(), Entry { mtime: 1, ..on_disk })]),
		&Baseline::default(),
	);
	let writer = Arc::new(Mutex::new(Vec::new()));
	forward_local_events(
		root.path(),
		vec![FsEvent::Modified(PathBuf::from(rel))],
		&writer,
		false,
		&Suppression::default(),
		false,
		&IgnoreStack::from_manifest(root.path(), &[]),
		&GitGate::default(),
		&baseline,
	)
	.await
	.unwrap();

	let wire = writer.lock().await.clone();
	let mut reader = wire.as_slice();
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::Touch { path, .. } if path == Path::new(rel)
	));
	assert!(reader.is_empty());
}

#[test]
fn reads_remotes_from_git_config_including_gitdir_files() {
	let root = TestDir::new("git-remotes");
	fs::create_dir_all(root.path().join(".git")).unwrap();
	fs::write(
        root.path().join(".git/config"),
        "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = git@github.com:Muvon/synx.git\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n[remote \"mirror\"]\n\turl = https://github.com/Muvon/synx\n[branch \"main\"]\n\tremote = origin\n\turl = https://example.com/ignored\n",
    )
    .unwrap();
	assert_eq!(git_remotes(root.path()), vec!["github.com/muvon/synx".to_string()]);

	// `.git` as a file (submodule / linked worktree) with commondir.
	let wt = TestDir::new("git-remotes-worktree");
	fs::create_dir_all(wt.path().join(".git-common")).unwrap();
	fs::write(wt.path().join(".git"), "gitdir: .git-common\n").unwrap();
	fs::write(wt.path().join(".git-common/commondir"), ".\n").unwrap();
	fs::write(
		wt.path().join(".git-common/config"),
		"[remote \"origin\"]\n\turl = ssh://git@github.com:22/Muvon/synx.git\n",
	)
	.unwrap();
	assert_eq!(git_remotes(wt.path()), vec!["github.com/muvon/synx".to_string()]);

	// Not a repo → empty, never an error.
	let plain = TestDir::new("git-remotes-plain");
	assert!(git_remotes(plain.path()).is_empty());
}

#[test]
fn normalizes_git_urls_across_schemes_and_syntaxes() {
	let canon = "github.com/muvon/synx";
	for url in [
		"git@github.com:Muvon/synx.git",
		"ssh://git@github.com:22/Muvon/synx.git",
		"ssh://github.com/Muvon/synx",
		"https://github.com/Muvon/synx.git",
		"http://user:pass@github.com:80/Muvon/synx.git/",
		"HTTPS://GitHub.Com/Muvon/Synx",
	] {
		assert_eq!(normalize_git_url(url), canon, "{url}");
	}
	assert_eq!(normalize_git_url("/local/path/repo.git"), "/local/path/repo");
	assert_eq!(normalize_git_url("github.com"), "github.com");
}

#[test]
fn conflicts_only_when_both_sides_have_disjoint_remotes() {
	let a = vec!["github.com/a".to_string()];
	let b = vec!["github.com/b".to_string()];
	assert!(git_remotes_conflict(&a, &b));
	assert!(!git_remotes_conflict(
		&a,
		&["gitlab.com/x".to_string(), "github.com/a".to_string()]
	));
	// Unidentifiable sides never conflict.
	assert!(!git_remotes_conflict(&a, &[]));
	assert!(!git_remotes_conflict(&[], &b));
	assert!(!git_remotes_conflict(&[], &[]));
}

#[tokio::test]
async fn rename_forwarding_touches_unchanged_files_and_rekeys_the_baseline() {
	let root = TestDir::new("rename-fwd");
	fs::create_dir(root.path().join("dir")).unwrap();
	fs::write(root.path().join("dir/child"), b"kept").unwrap();
	fs::write(root.path().join("same"), b"same").unwrap();
	fs::write(root.path().join("edited"), b"v1").unwrap();
	let mut converged = HashMap::new();
	for rel in ["dir", "dir/child", "same", "edited"] {
		let e = build_entry(root.path(), Path::new(rel)).unwrap().unwrap();
		converged.insert(e.path.clone(), e);
	}
	let baseline = LiveBaseline::seed(
		root.path().to_path_buf(),
		converged,
		&crate::baseline::Baseline::default(),
	);

	fs::rename(root.path().join("dir"), root.path().join("moved")).unwrap();
	fs::rename(root.path().join("same"), root.path().join("same2")).unwrap();
	fs::rename(root.path().join("edited"), root.path().join("edited2")).unwrap();
	fs::write(root.path().join("edited2"), b"v2").unwrap();

	let writer = Arc::new(Mutex::new(Vec::new()));
	let renamed = |from: &str, to: &str| FsEvent::Renamed {
		from: PathBuf::from(from),
		to: PathBuf::from(to),
	};
	forward_local_events(
		root.path(),
		vec![
			renamed("dir", "moved"),
			renamed("same", "same2"),
			renamed("edited", "edited2"),
		],
		&writer,
		false,
		&Suppression::default(),
		false,
		&IgnoreStack::from_manifest(root.path(), &[]),
		&GitGate::default(),
		&baseline,
	)
	.await
	.unwrap();

	let wire = writer.lock().await.clone();
	let mut reader = wire.as_slice();
	// A moved directory is one rename; its children never cross the wire.
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::Rename { from, to } if from == Path::new("dir") && to == Path::new("moved")
	));
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::MkDir { entry } if entry.path == Path::new("moved")
	));
	// Unchanged content: metadata only, no body.
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::Rename { from, to } if from == Path::new("same") && to == Path::new("same2")
	));
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::Touch { path, .. } if path == Path::new("same2")
	));
	// Moved and edited: the new body follows the rename.
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::Rename { from, to } if from == Path::new("edited") && to == Path::new("edited2")
	));
	assert!(matches!(
		read_message(&mut reader).await.unwrap(),
		Message::FileData { entry, content }
			if entry.path == Path::new("edited2") && content == b"v2"
	));
	assert!(reader.is_empty());

	// The baseline followed the moves, child included, so a sweep has
	// nothing left to re-send or delete.
	let keys = baseline.with_entries(|e| {
		let mut keys: Vec<PathBuf> = e.keys().cloned().collect();
		keys.sort();
		keys
	});
	assert_eq!(keys, ["edited2", "moved", "moved/child", "same2"].map(PathBuf::from));
	assert_eq!(
		baseline.with_entries(|e| e[Path::new("moved/child")].hash),
		*blake3::hash(b"kept").as_bytes()
	);
	let cache = Arc::new(StdMutex::new(HashCache::default()));
	let events = reconcile_sweep(root.path(), &baseline, &cache, &GitGate::default())
		.await
		.unwrap();
	assert_eq!(events, Some(Vec::new()));
}

#[tokio::test]
async fn incoming_rename_rekeys_the_baseline_subtree() {
	let root = TestDir::new("rename-in");
	fs::create_dir(root.path().join("dir")).unwrap();
	fs::write(root.path().join("dir/child"), b"kept").unwrap();
	let mut converged = HashMap::new();
	for rel in ["dir", "dir/child"] {
		let e = build_entry(root.path(), Path::new(rel)).unwrap().unwrap();
		converged.insert(e.path.clone(), e);
	}
	let ctx = SessionCtx {
		baseline: LiveBaseline::seed(
			root.path().to_path_buf(),
			converged,
			&crate::baseline::Baseline::default(),
		),
		..session_ctx(root.path())
	};
	let writer = Arc::new(Mutex::new(Vec::new()));

	handle_incoming(
		&ctx,
		Message::Rename {
			from: PathBuf::from("dir"),
			to: PathBuf::from("moved"),
		},
		&Suppression::default(),
		&Pending::default(),
		&writer,
		true,
	)
	.await
	.unwrap();

	assert!(root.path().join("moved/child").is_file());
	let keys = ctx.baseline.with_entries(|e| {
		let mut keys: Vec<PathBuf> = e.keys().cloned().collect();
		keys.sort();
		keys
	});
	assert_eq!(keys, ["moved", "moved/child"].map(PathBuf::from));
	assert!(writer.lock().await.is_empty());
}

#[test]
fn applied_delete_suppresses_the_echo_without_guarding_the_peers_recreate() {
	let root = TestDir::new("applied-del");
	let path = PathBuf::from("file");
	let suppression = Suppression::default();

	// Deleted on the peer's instruction: our own watcher echo is still
	// suppressed, but that peer's later content for the path came after
	// its delete on one ordered stream, so it is newer and never stale.
	suppression.mark_applied_delete(path.clone());
	assert!(suppression.is_echo(root.path(), &FsEvent::Removed(path.clone())));
	assert!(!suppression.is_recently_deleted(&path));

	// The watcher echo of that unlink must not downgrade it to a local
	// delete, which would re-arm the guard against the same peer.
	suppression.mark_observed_deleted(path.clone());
	assert!(!suppression.is_recently_deleted(&path));
	assert!(suppression.is_echo(root.path(), &FsEvent::Removed(path.clone())));

	// A delete made here still guards in-flight peer content, and now
	// releases the path once the window passes. Previously the mark was
	// only dropped by the pruning sweep in `is_echo`, which runs only when
	// an event happens to arrive, so on a quiet tree the guard held the
	// path for the rest of the session.
	for mark in [Suppression::mark_deleted, Suppression::mark_observed_deleted] {
		mark(&suppression, path.clone());
		assert!(suppression.is_recently_deleted(&path));
		suppression.backdate(&path, SUPPRESS_TTL + Duration::from_secs(1));
		assert!(!suppression.is_recently_deleted(&path));
	}
}

#[tokio::test]
async fn a_peers_delete_never_blocks_that_peers_recreate() {
	// A `git checkout` or rebase that removes paths and brings them back
	// sends Delete then content for the same path down one ordered stream.
	// Dropping the second as a stale create lost the path on this side
	// while the sender recorded it converged, and the next session read
	// that baseline as proof we had deleted it and removed the sender's
	// copy too.
	let root = TestDir::new("recreate");
	let ctx = session_ctx(root.path());
	let suppress = Suppression::default();
	let pending = Pending::default();
	let writer = Arc::new(Mutex::new(Vec::new()));

	fs::write(root.path().join("file"), b"v1").unwrap();
	fs::create_dir(root.path().join("dir")).unwrap();
	std::os::unix::fs::symlink("file", root.path().join("link")).unwrap();

	for path in ["file", "dir", "link"] {
		handle_incoming(
			&ctx,
			Message::Delete {
				path: PathBuf::from(path),
			},
			&suppress,
			&pending,
			&writer,
			true,
		)
		.await
		.unwrap();
		assert!(!root.path().join(path).exists(), "{path}");
	}

	let mut link = kind_entry("link", EntryKind::Symlink);
	link.link_target = Some(PathBuf::from("file"));
	for message in [
		Message::FileData {
			entry: file_entry("file", b"v2"),
			content: b"v2".to_vec(),
		},
		Message::MkDir {
			entry: kind_entry("dir", EntryKind::Dir),
		},
		Message::MkSymlink { entry: link },
	] {
		handle_incoming(&ctx, message, &suppress, &pending, &writer, true)
			.await
			.unwrap();
	}
	assert_eq!(fs::read(root.path().join("file")).unwrap(), b"v2");
	assert!(root.path().join("dir").is_dir());
	assert_eq!(fs::read_link(root.path().join("link")).unwrap(), Path::new("file"));

	// A rename the peer sends after its own delete of the source is newer
	// too: the source is back, so the move must land.
	handle_incoming(
		&ctx,
		Message::Rename {
			from: PathBuf::from("file"),
			to: PathBuf::from("moved"),
		},
		&suppress,
		&pending,
		&writer,
		true,
	)
	.await
	.unwrap();
	assert_eq!(fs::read(root.path().join("moved")).unwrap(), b"v2");
	assert!(!root.path().join("file").exists());

	// Unchanged: content the peer had already put on the wire when the
	// local user deleted the path must still not resurrect it.
	fs::write(root.path().join("gone"), b"x").unwrap();
	fs::remove_file(root.path().join("gone")).unwrap();
	suppress.mark_deleted(PathBuf::from("gone"));
	handle_incoming(
		&ctx,
		Message::FileData {
			entry: file_entry("gone", b"stale"),
			content: b"stale".to_vec(),
		},
		&suppress,
		&pending,
		&writer,
		true,
	)
	.await
	.unwrap();
	assert!(!root.path().join("gone").exists());
}

/// The marks the watcher leaves when it sees `paths` vanish: its notify
/// thread records every removal it observes, whoever caused it.
fn observe_removals(suppress: &Suppression, paths: &[&str]) {
	for path in paths {
		suppress.mark_observed_deleted(PathBuf::from(path));
	}
}

#[tokio::test]
async fn a_peers_directory_delete_never_blocks_that_peers_recreate_of_its_children() {
	// `git checkout master && git pull` removes a directory the old branch
	// lacks and brings it back two seconds later: one `Delete` for the
	// directory, then its content again, on one ordered stream. The delete
	// took the children with it, the watcher saw them vanish, and their
	// content was dropped as a stale create. The directory came back empty,
	// the sender recorded the files converged, and the next session removed
	// the sender's copies as deleted here.
	let root = TestDir::new("recreate-dir");
	let ctx = session_ctx(root.path());
	let suppress = Suppression::default();
	let pending = Pending::default();
	let writer = Arc::new(Mutex::new(Vec::new()));

	fs::create_dir_all(root.path().join("dir/sub")).unwrap();
	fs::write(root.path().join("dir/file"), b"v1").unwrap();
	fs::write(root.path().join("dir/sub/file"), b"v1").unwrap();
	std::os::unix::fs::symlink("file", root.path().join("dir/link")).unwrap();

	handle_incoming(
		&ctx,
		Message::Delete {
			path: PathBuf::from("dir"),
		},
		&suppress,
		&pending,
		&writer,
		true,
	)
	.await
	.unwrap();
	assert!(!root.path().join("dir").exists());
	let removed = ["dir/file", "dir/sub/file", "dir/sub", "dir/link", "dir"];
	observe_removals(&suppress, &removed);

	// Our own apply removed them, so none of it goes back to the peer.
	for path in removed {
		assert!(
			suppress.is_echo(root.path(), &FsEvent::Removed(PathBuf::from(path))),
			"{path}"
		);
	}

	let mut link = kind_entry("dir/link", EntryKind::Symlink);
	link.link_target = Some(PathBuf::from("file"));
	for message in [
		Message::MkDir {
			entry: kind_entry("dir", EntryKind::Dir),
		},
		Message::MkDir {
			entry: kind_entry("dir/sub", EntryKind::Dir),
		},
		Message::FileData {
			entry: file_entry("dir/file", b"v2"),
			content: b"v2".to_vec(),
		},
		Message::FileData {
			entry: file_entry("dir/sub/file", b"v2"),
			content: b"v2".to_vec(),
		},
		Message::MkSymlink { entry: link },
	] {
		handle_incoming(&ctx, message, &suppress, &pending, &writer, true)
			.await
			.unwrap();
	}
	assert_eq!(fs::read(root.path().join("dir/file")).unwrap(), b"v2");
	assert_eq!(fs::read(root.path().join("dir/sub/file")).unwrap(), b"v2");
	assert_eq!(fs::read_link(root.path().join("dir/link")).unwrap(), Path::new("file"));
}

#[tokio::test]
async fn a_refused_directory_delete_never_blocks_the_recreate_of_what_it_removed() {
	// The delete is refused because one child carries an unsent change, yet
	// the converged children are gone. The peer's later content for them is
	// as new as after a delete that landed in full.
	let root = TestDir::new("recreate-kept-dir");
	fs::create_dir(root.path().join("pkg")).unwrap();
	fs::write(root.path().join("pkg/same"), b"converged").unwrap();
	fs::write(root.path().join("pkg/changed"), b"edited here").unwrap();
	let mut ctx = session_ctx(root.path());
	let converged = [
		kind_entry("pkg", EntryKind::Dir),
		file_entry("pkg/same", b"converged"),
		file_entry("pkg/changed", b"as last synced"),
	]
	.map(|entry| (entry.path.clone(), entry));
	ctx.baseline = LiveBaseline::seed(
		root.path().to_path_buf(),
		HashMap::from(converged),
		&Baseline::default(),
	);
	let suppress = Suppression::default();
	let pending = Pending::default();
	let writer = Arc::new(Mutex::new(Vec::new()));

	let refused = handle_incoming(
		&ctx,
		Message::Delete {
			path: PathBuf::from("pkg"),
		},
		&suppress,
		&pending,
		&writer,
		true,
	)
	.await
	.unwrap_err();
	assert!(refused.to_string().contains("keeping ours"), "{refused}");
	assert!(!root.path().join("pkg/same").exists());
	observe_removals(&suppress, &["pkg/same"]);

	handle_incoming(
		&ctx,
		Message::FileData {
			entry: file_entry("pkg/same", b"v2"),
			content: b"v2".to_vec(),
		},
		&suppress,
		&pending,
		&writer,
		true,
	)
	.await
	.unwrap();
	assert_eq!(fs::read(root.path().join("pkg/same")).unwrap(), b"v2");
	assert_eq!(fs::read(root.path().join("pkg/changed")).unwrap(), b"edited here");
}

/// A tree with `deps/tool/run.sh`, converged with the peer: the baseline
/// holds every path, and the suppression map still has the hash of the file
/// from the sync that sent it.
fn converged_tool_dir(root: &Path) -> (LiveBaseline, Suppression) {
	fs::create_dir_all(root.join("deps/tool")).unwrap();
	fs::write(root.join("deps/tool/run.sh"), b"body").unwrap();
	let suppress = Suppression::default();
	let mut converged = HashMap::new();
	for path in ["deps", "deps/tool", "deps/tool/run.sh"] {
		let entry = build_entry(root, Path::new(path)).unwrap().unwrap();
		if entry.kind == EntryKind::File {
			suppress.mark_set(entry.path.clone(), entry.mtime, entry.hash, entry.mode);
		}
		converged.insert(entry.path.clone(), entry);
	}
	let baseline = LiveBaseline::seed(root.to_path_buf(), converged, &Baseline::default());
	(baseline, suppress)
}

async fn forward(root: &Path, events: Vec<FsEvent>, suppress: &Suppression, baseline: &LiveBaseline) -> Vec<Message> {
	let writer = Arc::new(Mutex::new(Vec::new()));
	forward_local_events(
		root,
		events,
		&writer,
		false,
		suppress,
		false,
		&IgnoreStack::from_manifest(root, &[]),
		&GitGate::default(),
		baseline,
	)
	.await
	.unwrap();
	let wire = writer.lock().await.clone();
	let mut reader = wire.as_slice();
	let mut sent = Vec::new();
	while !reader.is_empty() {
		sent.push(read_message(&mut reader).await.unwrap());
	}
	sent
}

#[tokio::test]
async fn a_restored_directory_sends_its_files_in_full_again() {
	// `git checkout master && git pull` removes a directory the old branch
	// lacks and restores it with the same content. The watcher reports the
	// removal as one event for the directory, the peer deletes the whole
	// tree, and the files beneath it were still on record as held by the
	// peer: the restore went out as a `Touch`, which the peer drops for a
	// file it does not have.
	let root = TestDir::new("restore-dir-events");
	let (baseline, suppress) = converged_tool_dir(root.path());

	fs::remove_dir_all(root.path().join("deps/tool")).unwrap();
	let sent = forward(
		root.path(),
		vec![FsEvent::Removed(PathBuf::from("deps/tool"))],
		&suppress,
		&baseline,
	)
	.await;
	assert!(matches!(sent.as_slice(), [Message::Delete { path }] if path == Path::new("deps/tool")));

	fs::create_dir(root.path().join("deps/tool")).unwrap();
	fs::write(root.path().join("deps/tool/run.sh"), b"body").unwrap();
	let sent = forward(
		root.path(),
		vec![
			FsEvent::Created(PathBuf::from("deps/tool")),
			FsEvent::Created(PathBuf::from("deps/tool/run.sh")),
		],
		&suppress,
		&baseline,
	)
	.await;
	assert!(
		matches!(
			sent.as_slice(),
			[Message::MkDir { entry: dir }, Message::FileData { entry: file, content }]
				if dir.path == Path::new("deps/tool")
					&& file.path == Path::new("deps/tool/run.sh")
					&& content == b"body"
		),
		"{sent:?}"
	);
}

#[tokio::test]
async fn the_sweep_finds_a_restored_directory_the_watcher_reported_as_one_event() {
	// Same removal and restore, but the watcher reports the restore as one
	// event for the directory too: its files appeared before the new
	// directory was watched. The sweep is what sends them, and it compared
	// them with baseline entries that outlived the directory's delete.
	let root = TestDir::new("restore-dir-sweep");
	let (baseline, suppress) = converged_tool_dir(root.path());

	fs::remove_dir_all(root.path().join("deps/tool")).unwrap();
	forward(
		root.path(),
		vec![FsEvent::Removed(PathBuf::from("deps/tool"))],
		&suppress,
		&baseline,
	)
	.await;
	fs::create_dir(root.path().join("deps/tool")).unwrap();
	fs::write(root.path().join("deps/tool/run.sh"), b"body").unwrap();
	forward(
		root.path(),
		vec![FsEvent::Created(PathBuf::from("deps/tool"))],
		&suppress,
		&baseline,
	)
	.await;

	let cache = Arc::new(StdMutex::new(HashCache::load(root.path())));
	let events = reconcile_sweep(root.path(), &baseline, &cache, &GitGate::default())
		.await
		.unwrap()
		.expect("swept");
	assert!(
		matches!(events.as_slice(), [FsEvent::Modified(path)] if path == Path::new("deps/tool/run.sh")),
		"{events:?}"
	);
	let sent = forward(root.path(), events, &suppress, &baseline).await;
	assert!(
		matches!(
			sent.as_slice(),
			[Message::FileData { entry, content }]
				if entry.path == Path::new("deps/tool/run.sh") && content == b"body"
		),
		"{sent:?}"
	);
}

/// The wire to the peer, and the git command the user starts once the first
/// op of a batch is on it: a replay that ships hundreds of objects runs long
/// enough for the next command to begin before it ends.
struct GitStartsMidBatch {
	wire: Vec<u8>,
	git: Option<Box<dyn FnOnce() + Send>>,
}

impl AsyncWrite for GitStartsMidBatch {
	fn poll_write(
		self: std::pin::Pin<&mut Self>,
		_: &mut std::task::Context<'_>,
		buf: &[u8],
	) -> std::task::Poll<std::io::Result<usize>> {
		let this = self.get_mut();
		this.wire.extend_from_slice(buf);
		if let Some(git) = this.git.take() {
			git();
		}
		std::task::Poll::Ready(Ok(buf.len()))
	}

	fn poll_flush(
		self: std::pin::Pin<&mut Self>,
		_: &mut std::task::Context<'_>,
	) -> std::task::Poll<std::io::Result<()>> {
		std::task::Poll::Ready(Ok(()))
	}

	fn poll_shutdown(
		self: std::pin::Pin<&mut Self>,
		_: &mut std::task::Context<'_>,
	) -> std::task::Poll<std::io::Result<()>> {
		std::task::Poll::Ready(Ok(()))
	}
}

async fn decode(wire: &[u8]) -> Vec<Message> {
	let mut reader = wire;
	let mut messages = Vec::new();
	while !reader.is_empty() {
		messages.push(read_message(&mut reader).await.unwrap());
	}
	messages
}

#[tokio::test]
async fn a_rebase_started_during_a_replay_leaves_no_sequencer_dir_on_either_side() {
	// Both mode with `.git/` synced. A rebase on the client just ended and the
	// paths it touched replay to the agent in one batch; the user starts the
	// next `git rebase -i` while that batch is still going out. Shipped, its
	// fresh sequencer file kept the agent's gate shut for `STALE_AFTER`, the
	// agent took its own echo of the directory it created for that file as
	// local git work, and when the gate opened it sent the directory back and
	// refused the client's delete of it: an empty `.git/rebase-merge` on both
	// sides, and git saying "You are currently rebasing" after a checkout.
	let mac = TestDir::new("rebase-mid-replay-client");
	let dev = TestDir::new("rebase-mid-replay-agent");
	for root in [&mac, &dev] {
		fs::create_dir(root.path().join(".git")).unwrap();
	}
	let client = session_ctx(mac.path());
	let agent = session_ctx(dev.path());
	let (client_suppress, agent_suppress) = (Suppression::default(), Suppression::default());
	let (client_pending, agent_pending) = (Pending::default(), Pending::default());
	let sequencer = [".git/rebase-merge/head-name", ".git/rebase-merge/interactive"];

	for path in sequencer {
		client.gate.defer_out(PathBuf::from(path));
	}
	let client_rebase = mac.path().join(".git/rebase-merge");
	let started = client_rebase.clone();
	let replay = Arc::new(Mutex::new(GitStartsMidBatch {
		wire: Vec::new(),
		git: Some(Box::new(move || {
			fs::create_dir(&started).unwrap();
			for name in ["head-name", "interactive"] {
				fs::write(started.join(name), b"").unwrap();
			}
		})),
	}));
	replay_deferred(&client, &client_suppress, &client_pending, &replay, true, true)
		.await
		.unwrap();

	let to_client = Arc::new(Mutex::new(Vec::new()));
	for msg in decode(&replay.lock().await.wire).await {
		handle_incoming(&agent, msg, &agent_suppress, &agent_pending, &to_client, true)
			.await
			.unwrap();
	}
	// The agent's watcher reports the directory an apply created for a file.
	let agent_rebase = dev.path().join(".git/rebase-merge");
	if agent_rebase.exists() {
		forward_local_events(
			dev.path(),
			vec![FsEvent::Created(PathBuf::from(".git/rebase-merge"))],
			&to_client,
			false,
			&agent_suppress,
			false,
			&agent.ignores,
			&agent.gate,
			&agent.baseline,
		)
		.await
		.unwrap();
	}

	// The rebase finishes, the user checks out another branch, and the client
	// sends the removal of the sequencer state.
	fs::remove_dir_all(&client_rebase).unwrap();
	for path in sequencer.into_iter().chain([".git/rebase-merge"]) {
		let msg = Message::Delete {
			path: PathBuf::from(path),
		};
		handle_incoming(&agent, msg, &agent_suppress, &agent_pending, &to_client, true)
			.await
			.unwrap();
	}

	// `STALE_AFTER` later whatever the agent still holds is stale, its gate
	// settles, and it replays what it queued.
	if let Ok(children) = fs::read_dir(&agent_rebase) {
		let stopped = SystemTime::now() - Duration::from_secs(601);
		for child in children {
			fs::set_times(child.unwrap().path(), FileTimes::new().set_modified(stopped)).unwrap();
		}
	}
	agent.gate.inner.lock().unwrap().last_busy = Some(Instant::now() - GIT_SETTLE);
	replay_deferred(&agent, &agent_suppress, &agent_pending, &to_client, true, true)
		.await
		.unwrap();
	let to_agent = Arc::new(Mutex::new(Vec::new()));
	for msg in decode(&to_client.lock().await).await {
		handle_incoming(&client, msg, &client_suppress, &client_pending, &to_agent, true)
			.await
			.unwrap();
	}

	assert!(
		!client_rebase.exists(),
		"the client got a sequencer dir back after its rebase ended"
	);
	assert!(
		!agent_rebase.exists(),
		"the agent kept a sequencer dir the client removed"
	);
}

#[tokio::test]
async fn a_sequencer_file_applied_for_the_peer_is_not_a_git_operation_here() {
	// The peer's rebase state arrives with the peer's fresh mtime. It is the
	// peer's operation: queued here behind it, the peer's own removal of that
	// state and every `.git/` write after it waited `STALE_AFTER`.
	let root = TestDir::new("applied-marker");
	fs::create_dir(root.path().join(".git")).unwrap();
	let ctx = session_ctx(root.path());
	let suppress = Suppression::default();
	let pending = Pending::default();
	let writer = Arc::new(Mutex::new(Vec::new()));
	let now_ns = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() as i64;
	let interactive = Entry {
		mtime: now_ns,
		..file_entry(".git/rebase-merge/interactive", b"")
	};
	for msg in [
		Message::FileData {
			entry: interactive,
			content: Vec::new(),
		},
		Message::FileData {
			entry: file_entry(".git/index", b"checked out"),
			content: b"checked out".to_vec(),
		},
	] {
		handle_incoming(&ctx, msg, &suppress, &pending, &writer, true)
			.await
			.unwrap();
	}
	assert!(!ctx.gate.has_deferred());
	assert_eq!(fs::read(root.path().join(".git/index")).unwrap(), b"checked out");

	for path in [".git/rebase-merge/interactive", ".git/rebase-merge"] {
		let msg = Message::Delete {
			path: PathBuf::from(path),
		};
		handle_incoming(&ctx, msg, &suppress, &pending, &writer, true)
			.await
			.unwrap();
	}
	assert!(!root.path().join(".git/rebase-merge").exists());

	// The same file written by a git command here is an operation here.
	let rebase = root.path().join(".git/rebase-merge");
	fs::create_dir(&rebase).unwrap();
	fs::write(rebase.join("interactive"), b"").unwrap();
	assert!(ctx.gate.busy(root.path()));
}

#[tokio::test]
async fn a_directory_created_for_an_applied_file_is_an_echo() {
	// Applying the peer's object creates its fan-out directory. The watcher
	// reports that directory while a git command runs here; taken for local
	// git work, it was queued as ours, sent back after the command, and the
	// peer's delete of it (a `git gc` there) was refused as superseded.
	let root = TestDir::new("applied-dir-echo");
	fs::create_dir(root.path().join(".git")).unwrap();
	let ctx = session_ctx(root.path());
	let suppress = Suppression::default();
	let pending = Pending::default();
	let writer = Arc::new(Mutex::new(Vec::new()));
	let object = ".git/objects/bc/0e047193";
	handle_incoming(
		&ctx,
		Message::FileData {
			entry: file_entry(object, b"blob"),
			content: b"blob".to_vec(),
		},
		&suppress,
		&pending,
		&writer,
		true,
	)
	.await
	.unwrap();

	let lock = root.path().join(".git/index.lock");
	fs::write(&lock, b"lock").unwrap();
	forward_local_events(
		root.path(),
		vec![
			FsEvent::Created(PathBuf::from(".git/objects/bc")),
			FsEvent::Created(PathBuf::from(object)),
		],
		&writer,
		false,
		&suppress,
		false,
		&ctx.ignores,
		&ctx.gate,
		&ctx.baseline,
	)
	.await
	.unwrap();
	let msg = Message::Delete {
		path: PathBuf::from(".git/objects/bc"),
	};
	handle_incoming(&ctx, msg, &suppress, &pending, &writer, true)
		.await
		.unwrap();

	fs::remove_file(&lock).unwrap();
	ctx.gate.inner.lock().unwrap().last_busy = Some(Instant::now() - GIT_SETTLE);
	replay_deferred(&ctx, &suppress, &pending, &writer, true, true)
		.await
		.unwrap();

	assert!(!root.path().join(".git/objects/bc").exists());
	let sent = decode(&writer.lock().await).await;
	assert!(sent.is_empty(), "{sent:?}");
}
