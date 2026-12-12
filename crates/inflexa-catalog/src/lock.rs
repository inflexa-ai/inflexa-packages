use std::path::Path;

use rattler_lock::LockFile;

use crate::{CatalogError, Result, read_file_bounded};

pub const MAX_LOCK_BYTES: usize = 32 * 1024 * 1024;

pub fn verify_lock_file(path: &Path) -> Result<()> {
    let lock_yaml = read_file_bounded(path, MAX_LOCK_BYTES)?;
    verify_lock_str(&lock_yaml)
}

pub fn verify_lock_str(lock_yaml: &str) -> Result<()> {
    let lock = LockFile::from_str_with_base_directory(lock_yaml, None)
        .map_err(|err| CatalogError::Lock(err.to_string()))?;

    let Some(tools) = lock.environment("tools") else {
        return Err(CatalogError::Validation(vec![
            "pixi.lock is missing required environment `tools`".to_string(),
        ]));
    };

    let mut errors = Vec::new();
    for (platform, packages) in tools.conda_packages_by_platform() {
        for conda in packages {
            let name = conda.name().as_normalized();
            if is_forbidden_tools_r_package(name) {
                errors.push(format!(
                    "environment `tools` ({}) must not contain R package {name:?}",
                    platform.name()
                ));
            }
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        errors.sort();
        Err(CatalogError::Validation(errors))
    }
}

fn is_forbidden_tools_r_package(name: &str) -> bool {
    name == "r"
        || name.starts_with("r-")
        || name.starts_with("_r-")
        || name.starts_with("bioconductor-")
}
