//! Fixture helpers shared by the integration tests.

use std::fs;
use std::path::{Path, PathBuf};

pub fn write_file(path: &Path, bytes: impl AsRef<[u8]>) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, bytes).expect("write fixture file");
}

/// Linux does not start a file that a process has open for writing (`Text file busy`). A child
/// that another test thread forks holds each open file of this process until it starts its program.
/// Thus `sh` writes the file, and this process never has it open.
#[cfg(unix)]
#[allow(dead_code, reason = "some test files start no program")]
pub fn write_executable(path: &Path, text: &str) {
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    fs::create_dir_all(path.parent().expect("parent dir")).expect("create parent dirs");
    let mut sh = Command::new("sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("run sh");
    let mut stdin = sh.stdin.take().expect("stdin of sh");
    stdin.write_all(text.as_bytes()).expect("write to sh");
    drop(stdin);
    assert!(sh.wait().expect("wait for sh").success());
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
