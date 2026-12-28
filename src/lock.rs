//! One client per local folder.
//!
//! The baseline is one file per local root. A second client on the same root
//! reads what the first one just recorded, compares it with a listing it took
//! earlier, and takes the first client's newest files for deletions made on
//! the peer. It then deletes them here, and the first client forwards that.

use anyhow::{Context, Result};
use std::fs::{self, File, TryLockError};
use std::io::{Read, Write};
use std::path::Path;

/// Lock `root` for this process. The lock lasts as long as the returned file
/// is open, and the OS releases it even when the process is killed.
pub fn acquire(root: &Path, lock_path: &Path) -> Result<File> {
	if let Some(parent) = lock_path.parent() {
		fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
	}
	let mut file = File::options()
		.read(true)
		.write(true)
		.create(true)
		.truncate(false)
		.open(lock_path)
		.with_context(|| format!("open {}", lock_path.display()))?;
	match file.try_lock() {
		Ok(()) => {}
		Err(TryLockError::WouldBlock) => {
			let mut pid = String::new();
			// The PID only helps the user find the other process.
			let _ = file.read_to_string(&mut pid);
			anyhow::bail!(
				"refusing to sync: synx is already running for {} (pid {})",
				root.display(),
				pid.trim()
			);
		}
		Err(TryLockError::Error(e)) => return Err(e).with_context(|| format!("lock {}", lock_path.display())),
	}
	file.set_len(0)?;
	writeln!(file, "{}", std::process::id())?;
	Ok(file)
}

#[cfg(test)]
#[path = "lock_tests.rs"]
mod tests;
