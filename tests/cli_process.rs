use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn synx() -> Command {
	Command::new(env!("CARGO_BIN_EXE_synx"))
}

#[test]
fn help_and_version_exit_successfully() {
	let help = synx().arg("--help").output().unwrap();
	assert!(help.status.success());
	assert!(String::from_utf8_lossy(&help.stdout).contains("Fast, real-time bidirectional"));

	let version = synx().arg("--version").output().unwrap();
	assert!(version.status.success());
	assert!(String::from_utf8_lossy(&version.stdout).contains("synx"));
}

#[test]
fn main_reports_missing_arguments_and_bad_agent_invocation() {
	let missing_local = synx().output().unwrap();
	assert!(!missing_local.status.success());
	assert!(String::from_utf8_lossy(&missing_local.stderr).contains("missing <LOCAL>"));

	let missing_remote = synx().arg(".").output().unwrap();
	assert!(!missing_remote.status.success());
	assert!(String::from_utf8_lossy(&missing_remote.stderr).contains("missing <REMOTE>"));

	let bad_agent = synx().arg("--agent").output().unwrap();
	assert!(!bad_agent.status.success());
	assert!(String::from_utf8_lossy(&bad_agent.stderr).contains("--agent requires a path"));
}

#[test]
fn client_rejects_an_invalid_remote_before_starting_ssh() {
	let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
	let root = std::env::temp_dir().join(format!("synx-cli-process-{}-{nonce}", std::process::id()));
	std::fs::create_dir_all(&root).unwrap();

	let output = synx().arg(&root).arg("not-a-remote").output().unwrap();
	let _ = std::fs::remove_dir_all(&root);
	assert!(!output.status.success());
	assert!(String::from_utf8_lossy(&output.stderr).contains("remote must be"));
}

#[test]
fn second_client_on_the_same_folder_refuses_to_start() {
	const REMOTE: &str = "synx-test.invalid:/x";
	let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
	let home = std::env::temp_dir().join(format!("synx-cli-lock-{}-{nonce}", std::process::id()));
	let root = home.join("project");
	std::fs::create_dir_all(root.join("sub")).unwrap();
	let client = |local: std::path::PathBuf| {
		let mut command = synx();
		command
			.env("HOME", &home)
			.env("XDG_CACHE_HOME", home.join("cache"))
			.arg(local)
			.arg(REMOTE);
		command
	};

	// The host does not exist, so the first client keeps reconnecting, which
	// is enough: it holds the folder from startup, connected or not.
	let mut first = client(root.clone())
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.spawn()
		.unwrap();
	let pid = first.id().to_string();
	let deadline = Instant::now() + Duration::from_secs(10);
	while !lock_names(&home, &pid) {
		assert!(Instant::now() < deadline, "the first client never took the lock");
		std::thread::sleep(Duration::from_millis(20));
	}

	// Another spelling of the same folder is still the same folder.
	let second = client(root.join("sub").join("..")).output().unwrap();
	first.kill().unwrap();
	first.wait().unwrap();
	let _ = std::fs::remove_dir_all(&home);

	assert!(!second.status.success());
	let stderr = String::from_utf8_lossy(&second.stderr);
	assert!(stderr.contains("already running"), "{stderr}");
	assert!(stderr.contains(&pid), "{stderr}");
}

/// Whether a lock file under `dir` holds `pid`.
fn lock_names(dir: &Path, pid: &str) -> bool {
	std::fs::read_dir(dir).is_ok_and(|entries| {
		entries.flatten().any(|entry| {
			let path = entry.path();
			if path.is_dir() {
				return lock_names(&path, pid);
			}
			path.extension().is_some_and(|extension| extension == "lock")
				&& std::fs::read_to_string(&path).is_ok_and(|text| text.trim() == pid)
		})
	})
}
