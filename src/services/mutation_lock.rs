//! Cross-process ownership locks for commands that mutate GPU state.

use fs2::FileExt;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Failure to establish exclusive ownership of a GPU mutation session.
#[derive(Debug, Error)]
pub enum MutationLockError {
    #[error("GPU {gpu_uuid} is already controlled by another nvctl process")]
    Busy { gpu_uuid: String },
    #[error("failed to manage GPU mutation locks: {0}")]
    Io(#[from] io::Error),
}

/// Holds exclusive advisory locks for a sorted set of stable GPU UUIDs.
#[derive(Debug)]
pub struct GpuMutationGuard {
    files: Vec<File>,
    #[cfg(target_os = "linux")]
    _global_claims: Vec<std::os::unix::net::UnixDatagram>,
}

impl GpuMutationGuard {
    /// Claim every selected GPU for the duration of a mutating command.
    pub fn acquire(gpu_uuids: &[String], owner: &str) -> Result<Self, MutationLockError> {
        Self::acquire_at(&lock_directory(), gpu_uuids, owner)
    }

    fn acquire_at(
        directory: &Path,
        gpu_uuids: &[String],
        owner: &str,
    ) -> Result<Self, MutationLockError> {
        let guard = Self::acquire_in(directory, gpu_uuids, owner)?;
        #[cfg(target_os = "linux")]
        {
            use std::os::linux::net::SocketAddrExt;
            use std::os::unix::net::{SocketAddr, UnixDatagram};
            // Abstract sockets are independent of the user's home and umask. The
            // kernel releases the claim when the last owning descriptor closes.
            let mut guard = guard;
            for uuid in gpu_uuids.iter().collect::<std::collections::BTreeSet<_>>() {
                let address = SocketAddr::from_abstract_name(format!("nvctl.gpu.{uuid}"))?;
                match UnixDatagram::bind_addr(&address) {
                    Ok(socket) => guard._global_claims.push(socket),
                    Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                        return Err(MutationLockError::Busy {
                            gpu_uuid: uuid.clone(),
                        });
                    }
                    Err(error) => return Err(error.into()),
                }
            }
            Ok(guard)
        }
        #[cfg(not(target_os = "linux"))]
        Ok(guard)
    }

    fn acquire_in(
        directory: &Path,
        gpu_uuids: &[String],
        owner: &str,
    ) -> Result<Self, MutationLockError> {
        fs::create_dir_all(directory)?;
        let mut sorted_uuids = gpu_uuids.to_vec();
        sorted_uuids.sort_unstable();
        sorted_uuids.dedup();

        // Explicitly unlock on every exit, including partial acquisition.
        let mut guard = Self {
            files: Vec::with_capacity(sorted_uuids.len()),
            #[cfg(target_os = "linux")]
            _global_claims: Vec::new(),
        };
        for gpu_uuid in sorted_uuids {
            let path = directory.join(lock_filename(&gpu_uuid));
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)?;
            match file.try_lock_exclusive() {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    return Err(MutationLockError::Busy { gpu_uuid });
                }
                Err(error) => return Err(error.into()),
            }

            guard.files.push(file);
            let file = guard.files.last_mut().expect("just pushed the locked file");
            file.set_len(0)?;
            file.seek(SeekFrom::Start(0))?;
            writeln!(file, "pid={}", std::process::id())?;
            writeln!(file, "owner={owner}")?;
            file.sync_data()?;
        }
        Ok(guard)
    }
}

impl Drop for GpuMutationGuard {
    fn drop(&mut self) {
        for file in self.files.iter().rev() {
            if let Err(error) = FileExt::unlock(file) {
                log::error!("Failed to release a GPU mutation lock: {error}");
            }
        }
    }
}

fn lock_directory() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("nvctl")
        .join("locks")
}

fn lock_filename(gpu_uuid: &str) -> String {
    let mut filename = String::from("gpu-");
    for byte in gpu_uuid.as_bytes() {
        let _ = write!(filename, "{byte:02x}");
    }
    filename.push_str(".lock");
    filename
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[cfg(target_os = "linux")]
    #[test]
    fn different_data_directories_contend_for_the_same_gpu() {
        const CHILD: &str = "NVCTL_TEST_CONTENDED_UUID";
        if let Some(uuid) = std::env::var_os(CHILD) {
            let uuid = uuid.into_string().unwrap();
            assert!(matches!(
                GpuMutationGuard::acquire(&[uuid], "child"),
                Err(MutationLockError::Busy { .. })
            ));
            return;
        }
        let directory = tempdir().unwrap();
        let uuid = format!("test-{}", std::process::id());
        let held =
            GpuMutationGuard::acquire_at(directory.path(), std::slice::from_ref(&uuid), "parent")
                .unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "services::mutation_lock::tests::different_data_directories_contend_for_the_same_gpu"])
            .env(CHILD, &uuid).env("XDG_DATA_HOME", directory.path()).status().unwrap();
        assert!(status.success());
        drop(held);
        GpuMutationGuard::acquire_at(directory.path(), &[uuid], "after release").unwrap();
    }

    #[test]
    fn rejects_contention_and_releases_on_drop() {
        let directory = tempdir().unwrap();
        let uuids = vec!["GPU-B".to_string(), "GPU-A".to_string()];
        let first = GpuMutationGuard::acquire_in(directory.path(), &uuids, "first").unwrap();

        assert!(matches!(
            GpuMutationGuard::acquire_in(
                directory.path(),
                &["GPU-A".to_string()],
                "second"
            ),
            Err(MutationLockError::Busy { gpu_uuid }) if gpu_uuid == "GPU-A"
        ));

        drop(first);
        GpuMutationGuard::acquire_in(directory.path(), &uuids, "second").unwrap();
    }

    #[test]
    fn duplicate_uuids_are_locked_once() {
        let directory = tempdir().unwrap();
        GpuMutationGuard::acquire_in(
            directory.path(),
            &["GPU-A".to_string(), "GPU-A".to_string()],
            "test",
        )
        .unwrap();
    }

    #[test]
    fn partial_multi_gpu_acquisition_releases_earlier_locks() {
        let directory = tempdir().unwrap();
        let held =
            GpuMutationGuard::acquire_in(directory.path(), &["GPU-B".to_string()], "held").unwrap();

        assert!(matches!(
            GpuMutationGuard::acquire_in(
                directory.path(),
                &["GPU-A".to_string(), "GPU-B".to_string()],
                "contender"
            ),
            Err(MutationLockError::Busy { gpu_uuid }) if gpu_uuid == "GPU-B"
        ));
        GpuMutationGuard::acquire_in(directory.path(), &["GPU-A".to_string()], "after-failure")
            .unwrap();
        drop(held);
    }
}
