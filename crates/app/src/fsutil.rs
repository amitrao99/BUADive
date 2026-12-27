//! Opening our own files without races: open once, then check that handle.

use std::fs::File;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use rustix::fs::{Mode, OFlags};

/// The effective user id, which is the owner of files we create.
pub fn euid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// Opens a directory. A final symlink is followed only if `follow` is set.
pub fn open_dir(path: &Path, follow: bool) -> io::Result<File> {
    let mut flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    if !follow {
        flags |= OFlags::NOFOLLOW;
    }
    Ok(File::from(rustix::fs::open(path, flags, Mode::empty())?))
}

/// Opens a file inside an already opened directory. `O_NONBLOCK` keeps a named
/// pipe planted there from hanging us; callers check the type afterwards.
pub fn open_at(dir: &File, name: &str, flags: OFlags) -> io::Result<File> {
    let flags = flags | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
    let mode = Mode::RUSR | Mode::WUSR;
    Ok(File::from(rustix::fs::openat(dir, name, flags, mode)?))
}

/// Requires the handle to belong to us and to carry none of the `forbidden`
/// permission bits.
pub fn check_owner_and_mode(file: &File, forbidden: u32, what: &Path) -> Result<(), String> {
    let meta = file
        .metadata()
        .map_err(|e| format!("cannot inspect {}: {e}", what.display()))?;
    if meta.uid() != euid() {
        return Err(format!(
            "{} is owned by another user (uid {})",
            what.display(),
            meta.uid()
        ));
    }
    let mode = meta.mode() & 0o7777;
    if mode & forbidden != 0 {
        return Err(format!(
            "{} has unsafe permissions {mode:04o}; fix with: chmod {:o} {}",
            what.display(),
            mode & !forbidden,
            what.display()
        ));
    }
    Ok(())
}

/// Like [`check_owner_and_mode`], and the handle must be a regular file.
pub fn check_regular(file: &File, forbidden: u32, what: &Path) -> Result<(), String> {
    let meta = file
        .metadata()
        .map_err(|e| format!("cannot inspect {}: {e}", what.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", what.display()));
    }
    check_owner_and_mode(file, forbidden, what)
}

#[cfg(test)]
pub mod testing {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A private scratch directory, removed when dropped.
    pub struct TempDir(PathBuf);

    impl TempDir {
        pub fn new() -> TempDir {
            use std::os::unix::fs::DirBuilderExt;
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "deskhand-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&path)
                .unwrap();
            TempDir(path)
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub fn chmod(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
}
