use super::acquire;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn second_client_on_the_same_root_is_refused_until_the_first_exits() {
	let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
	let dir = std::env::temp_dir().join(format!("synx-lock-test-{}-{nonce}", std::process::id()));
	let lock_path = dir.join("root.lock");
	let root = Path::new("/project");

	let first = acquire(root, &lock_path).unwrap();
	let refused = acquire(root, &lock_path).unwrap_err().to_string();
	assert!(refused.contains("already running for /project"), "{refused}");
	assert!(refused.contains(&format!("pid {}", std::process::id())), "{refused}");

	// Another folder is not affected.
	acquire(Path::new("/other"), &dir.join("other.lock")).unwrap();

	drop(first);
	acquire(root, &lock_path).unwrap();
	let _ = std::fs::remove_dir_all(&dir);
}
