//! Fixture helpers shared by the integration tests.

use std::fs;
use std::path::{Path, PathBuf};

pub fn write_file(path: &Path, bytes: impl AsRef<[u8]>) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, bytes).expect("write fixture file");
}

#[cfg(unix)]
pub fn running_as_root() -> bool {
    let euid = std::process::Command::new("id")
        .arg("-u")
        .output()
        .expect("run id -u");
    String::from_utf8_lossy(&euid.stdout).trim() == "0"
}

/// Restores mode 0700 on the given directories when dropped, so a temp dir cleanup can remove them.
#[cfg(unix)]
pub struct RestoreMode(pub Vec<PathBuf>);

#[cfg(unix)]
impl Drop for RestoreMode {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        for path in &self.0 {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).ok();
        }
    }
}
