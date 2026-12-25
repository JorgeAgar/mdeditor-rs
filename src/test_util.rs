//! Helpers shared by the unit tests.

use std::{
    ops::Deref,
    path::{Path, PathBuf},
};

/// A fresh, empty directory under the system temp dir, removed on drop. On
/// Unix it's mode 0700, so it passes as a private `XDG_RUNTIME_DIR`.
pub struct TempDir {
    _guard: tempfile::TempDir,
    path: PathBuf,
}

impl TempDir {
    pub fn new(name: &str) -> Self {
        let root = std::env::temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let prefix = format!("mdv-{name}-");
        let mut builder = tempfile::Builder::new();
        builder.prefix(&prefix);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let dir = builder.tempdir_in(&root).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let path = if root.is_relative() {
            root.join(dir.path().file_name().unwrap())
        } else {
            dir.path().to_path_buf()
        };
        Self { _guard: dir, path }
    }
}

impl Deref for TempDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.path
    }
}
