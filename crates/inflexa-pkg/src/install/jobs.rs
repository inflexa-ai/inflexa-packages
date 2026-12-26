//! How many compilers one build runs at the same time.

use std::ffi::OsStr;
use std::fs;
use std::num::NonZeroUsize;
use std::path::{Component, Path};

use crate::error::{PkgError, Result};

/// The conda tools and the build scripts of conda-forge take the number of jobs from it.
pub(super) const CPU_COUNT: &str = "CPU_COUNT";

/// The four largest compilers of a Stan model (`rstanarm`) have a peak of 3.5, 2.9, 2.7, and 2.7 GiB.
const MEMORY_OF_A_JOB: u64 = 3 << 30;
/// For the tools beside the compilers, and for a single compiler above `MEMORY_OF_A_JOB`.
const MEMORY_OF_THE_REST: u64 = 1 << 30;

/// The number of jobs that `asked`, the value of `CPU_COUNT`, gives. Else each core that this
/// container can use has one job, and each job has `MEMORY_OF_A_JOB`.
pub(super) fn jobs(asked: Option<&OsStr>) -> Result<NonZeroUsize> {
    if let Some(asked) = asked.filter(|asked| !asked.is_empty()) {
        return asked
            .to_str()
            .and_then(|asked| asked.parse().ok())
            .ok_or_else(|| {
                PkgError::Usage(format!(
                    "`{CPU_COUNT}` must be a number of jobs of at least 1, not `{}`",
                    asked.to_string_lossy()
                ))
            });
    }
    // The standard library reads the affinity and the CPU limit of the cgroup.
    let cores = std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN);
    Ok(for_machine(cores, memory(Path::new("/"))))
}

fn for_machine(cores: NonZeroUsize, memory: Option<u64>) -> NonZeroUsize {
    memory
        .and_then(|memory| {
            usize::try_from(memory.saturating_sub(MEMORY_OF_THE_REST) / MEMORY_OF_A_JOB).ok()
        })
        .and_then(NonZeroUsize::new)
        .map_or(NonZeroUsize::MIN, |of_memory| of_memory.min(cores))
}

/// The bytes that this container can still use: the free memory of the machine, or a smaller limit
/// of a cgroup. `root` is the root of the file system.
fn memory(root: &Path) -> Option<u64> {
    let read = |path: &Path| fs::read_to_string(root.join(path)).ok();
    let free = read(Path::new("proc/meminfo")).and_then(|text| {
        let line = text
            .lines()
            .find_map(|line| line.strip_prefix("MemAvailable:"))?;
        let kib: u64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
        kib.checked_mul(1024)
    });
    let of_process = read(Path::new("proc/self/cgroup")).unwrap_or_default();
    let limits = of_process.lines().flat_map(|line| {
        // `<id>:<controllers>:<path>`. Version 2 has no controllers.
        let mut fields = line.splitn(3, ':').skip(1);
        let (controllers, path) = (fields.next(), fields.next().unwrap_or_default());
        let (folder, file) = match controllers {
            Some("") => ("sys/fs/cgroup", "memory.max"),
            Some(of) if of.split(',').any(|name| name == "memory") => {
                ("sys/fs/cgroup/memory", "memory.limit_in_bytes")
            }
            _ => return Vec::new(),
        };
        // A limit of a parent also counts. In a container of version 1, only the root of the path
        // exists.
        Path::new(path)
            .ancestors()
            .filter_map(|path| {
                let inside: std::path::PathBuf = path
                    .components()
                    .filter(|part| matches!(part, Component::Normal(_)))
                    .collect();
                read(&Path::new(folder).join(inside).join(file))
            })
            // `max` is no limit.
            .filter_map(|limit| limit.trim().parse().ok())
            .collect()
    });
    // Without the free memory, the value of version 1 for no limit looks like a limit.
    limits.chain([free?]).min()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    /// The path and the text of each file.
    type Files<'a> = &'a [(&'a str, &'a str)];

    fn machine(files: Files<'_>) -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("tempdir");
        for (path, text) in files {
            let path = root.path().join(path);
            fs::create_dir_all(path.parent().expect("a parent")).expect("create dir");
            fs::write(path, text).expect("write");
        }
        root
    }

    const FREE_12_GIB: (&str, &str) = (
        "proc/meminfo",
        "MemTotal:       16777216 kB\nMemFree:         1048576 kB\nMemAvailable:   12582912 kB\n",
    );

    #[test]
    fn the_smallest_limit_of_the_memory_counts() {
        let cases: [(&str, Files<'_>, Option<u64>); 9] = [
            ("no file", &[], None),
            (
                "no free memory in the file",
                &[
                    ("proc/meminfo", "MemTotal: 16777216 kB\n"),
                    ("proc/self/cgroup", "4:memory:/\n"),
                    (
                        "sys/fs/cgroup/memory/memory.limit_in_bytes",
                        "9223372036854771712\n",
                    ),
                ],
                None,
            ),
            ("no cgroup", &[FREE_12_GIB], Some(12 * GIB)),
            (
                "version 2",
                &[
                    FREE_12_GIB,
                    ("proc/self/cgroup", "0::/\n"),
                    ("sys/fs/cgroup/memory.max", "4294967296\n"),
                ],
                Some(4 * GIB),
            ),
            (
                "version 2 without a limit",
                &[
                    FREE_12_GIB,
                    ("proc/self/cgroup", "0::/\n"),
                    ("sys/fs/cgroup/memory.max", "max\n"),
                ],
                Some(12 * GIB),
            ),
            (
                "a limit of a parent",
                &[
                    FREE_12_GIB,
                    ("proc/self/cgroup", "0::/pod/build\n"),
                    ("sys/fs/cgroup/pod/memory.max", "3221225472\n"),
                    ("sys/fs/cgroup/pod/build/memory.max", "max\n"),
                ],
                Some(3 * GIB),
            ),
            (
                "version 1, where the container does not see its path",
                &[
                    FREE_12_GIB,
                    (
                        "proc/self/cgroup",
                        "5:cpuset:/docker/a\n4:cpu,memory:/docker/a\n",
                    ),
                    ("sys/fs/cgroup/memory/memory.limit_in_bytes", "2147483648\n"),
                ],
                Some(2 * GIB),
            ),
            (
                "version 1 without a limit",
                &[
                    FREE_12_GIB,
                    ("proc/self/cgroup", "4:memory:/\n"),
                    (
                        "sys/fs/cgroup/memory/memory.limit_in_bytes",
                        "9223372036854771712\n",
                    ),
                ],
                Some(12 * GIB),
            ),
            (
                "a limit above the free memory",
                &[
                    FREE_12_GIB,
                    ("proc/self/cgroup", "0::/\n"),
                    ("sys/fs/cgroup/memory.max", "68719476736\n"),
                ],
                Some(12 * GIB),
            ),
        ];
        for (name, files, expected) in cases {
            assert_eq!(memory(machine(files).path()), expected, "{name}");
        }
    }

    #[test]
    fn each_job_has_a_core_and_its_memory() {
        let cases = [
            (4, Some(64 * GIB), 4),
            (4, Some(13 * GIB), 4),
            (4, Some(13 * GIB - 1), 3),
            (4, Some(7 * GIB), 2),
            (4, Some(7 * GIB - 1), 1),
            (4, Some(GIB), 1),
            (4, Some(0), 1),
            (4, None, 1),
            (1, Some(64 * GIB), 1),
        ];
        for (cores, memory, expected) in cases {
            let cores = NonZeroUsize::new(cores).expect("a core");
            assert_eq!(
                for_machine(cores, memory).get(),
                expected,
                "{cores} cores, {memory:?} bytes"
            );
        }
    }
}
