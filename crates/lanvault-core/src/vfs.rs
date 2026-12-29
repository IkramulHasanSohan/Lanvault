use crate::config::SharedFolder;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum VfsError {
    #[error("Permission denied: {0}")]
    PermissionDenied(String),
    #[error("Not found: {0}")]
    NotFound(String),
    #[error("Invalid path: {0}")]
    InvalidPath(String),
    #[error("Already exists: {0}")]
    AlreadyExists(String),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    /// Normalized virtual path starting with '/'
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    /// Unix timestamp in seconds (UTC)
    pub modified_ts: i64,
    pub can_read: bool,
    pub can_write: bool,
    pub mime: String,
}

#[derive(Debug, Clone)]
pub enum ResolvedPath {
    /// Virtual root "/" listing all enabled shared folders
    Root,
    /// A real path inside an allocated shared folder
    Real {
        share: SharedFolder,
        real_path: PathBuf,
        virtual_path: String,
    },
}

#[derive(Debug, Clone)]
pub struct VirtualFs {
    shares: Vec<SharedFolder>,
}

impl VirtualFs {
    pub fn new(shares: Vec<SharedFolder>) -> Self {
        Self { shares }
    }

    pub fn enabled_shares(&self) -> Vec<SharedFolder> {
        self.shares
            .iter()
            .filter(|s| s.enabled && (s.can_read || s.can_write))
            .cloned()
            .collect()
    }

    /// Normalize a virtual path (e.g. "/Photos/../Docs/a.txt" -> "/Docs/a.txt").
    pub fn normalize_virtual_path(cwd: &str, input: &str) -> String {
        let raw = input.replace('\\', "/");
        let combined = if raw.starts_with('/') {
            raw
        } else if cwd == "/" || cwd.is_empty() {
            format!("/{}", raw)
        } else {
            format!("{}/{}", cwd.trim_end_matches('/'), raw)
        };

        let mut segments: Vec<&str> = Vec::new();
        for seg in combined.split('/') {
            match seg {
                "" | "." => continue,
                ".." => {
                    segments.pop();
                }
                s => segments.push(s),
            }
        }
        if segments.is_empty() {
            "/".to_string()
        } else {
            format!("/{}", segments.join("/"))
        }
    }

    /// Resolve a virtual path to either Root or a strictly sandboxed real path inside an allocated folder.
    pub fn resolve(&self, virtual_path: &str) -> Result<ResolvedPath, VfsError> {
        let norm = Self::normalize_virtual_path("/", virtual_path);
        if norm == "/" {
            return Ok(ResolvedPath::Root);
        }

        let trimmed = norm.trim_start_matches('/');
        let mut parts = trimmed.splitn(2, '/');
        let share_name = parts
            .next()
            .ok_or_else(|| VfsError::InvalidPath(virtual_path.to_string()))?;
        let rel = parts.next().unwrap_or("");

        let share = self
            .shares
            .iter()
            .find(|s| s.enabled && s.name.eq_ignore_ascii_case(share_name))
            .ok_or_else(|| VfsError::NotFound(format!("Share '{}' not found", share_name)))?
            .clone();

        let canonical_root = std::fs::canonicalize(&share.path).map_err(|_| {
            VfsError::NotFound(format!(
                "Shared folder '{}' path does not exist on disk",
                share.name
            ))
        })?;

        let mut target = canonical_root.clone();
        if !rel.is_empty() {
            for comp in Path::new(rel).components() {
                match comp {
                    Component::Normal(c) => target.push(c),
                    Component::CurDir => {}
                    _ => {
                        return Err(VfsError::InvalidPath(
                            "Path traversal is not allowed".to_string(),
                        ))
                    }
                }
            }
        }

        // Verify the resolved target does not escape canonical_root via symlinks.
        if target.exists() {
            let canonical_target = std::fs::canonicalize(&target)?;
            if !canonical_target.starts_with(&canonical_root) {
                return Err(VfsError::PermissionDenied(
                    "Access outside shared folder is denied".to_string(),
                ));
            }
            return Ok(ResolvedPath::Real {
                share,
                real_path: canonical_target,
                virtual_path: norm,
            });
        } else {
            // If target doesn't exist yet (e.g. upload or mkdir), validate nearest existing ancestor.
            let mut ancestor = target.parent();
            while let Some(a) = ancestor {
                if a.exists() {
                    let canonical_ancestor = std::fs::canonicalize(a)?;
                    if !canonical_ancestor.starts_with(&canonical_root) {
                        return Err(VfsError::PermissionDenied(
                            "Access outside shared folder is denied".to_string(),
                        ));
                    }
                    break;
                }
                ancestor = a.parent();
            }
            return Ok(ResolvedPath::Real {
                share,
                real_path: target,
                virtual_path: norm,
            });
        }
    }

    pub fn list_dir(&self, virtual_path: &str) -> Result<(Vec<FileEntry>, bool, bool), VfsError> {
        match self.resolve(virtual_path)? {
            ResolvedPath::Root => {
                let mut entries = Vec::new();
                for share in self.enabled_shares() {
                    let mod_ts = std::fs::metadata(&share.path)
                        .and_then(|m| m.modified())
                        .map(|t| DateTime::<Utc>::from(t).timestamp())
                        .unwrap_or_else(|_| Utc::now().timestamp());
                    entries.push(FileEntry {
                        name: share.name.clone(),
                        path: format!("/{}", share.name),
                        is_dir: true,
                        size: 0,
                        modified_ts: mod_ts,
                        can_read: share.can_read,
                        can_write: share.can_write,
                        mime: "inode/directory".to_string(),
                    });
                }
                entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
                Ok((entries, true, false))
            }
            ResolvedPath::Real {
                share,
                real_path,
                virtual_path: norm,
            } => {
                if !share.can_read {
                    return Err(VfsError::PermissionDenied(format!(
                        "Read permission disabled for '{}'",
                        share.name
                    )));
                }
                if !real_path.exists() {
                    return Err(VfsError::NotFound(norm));
                }
                if !real_path.is_dir() {
                    return Err(VfsError::InvalidPath(format!("'{}' is not a directory", norm)));
                }

                let mut entries = Vec::new();
                for item in std::fs::read_dir(&real_path)? {
                    let Ok(item) = item else { continue };
                    let Ok(meta) = item.metadata() else { continue };
                    let name = item.file_name().to_string_lossy().to_string();
                    let is_dir = meta.is_dir();
                    let size = if is_dir { 0 } else { meta.len() };
                    let mod_ts = meta
                        .modified()
                        .map(|t| DateTime::<Utc>::from(t).timestamp())
                        .unwrap_or(0);
                    let entry_vpath = if norm == "/" {
                        format!("/{}", name)
                    } else {
                        format!("{}/{}", norm.trim_end_matches('/'), name)
                    };
                    let mime = if is_dir {
                        "inode/directory".to_string()
                    } else {
                        mime_guess::from_path(&name)
                            .first_or_octet_stream()
                            .essence_str()
                            .to_string()
                    };
                    entries.push(FileEntry {
                        name,
                        path: entry_vpath,
                        is_dir,
                        size,
                        modified_ts: mod_ts,
                        can_read: share.can_read,
                        can_write: share.can_write,
                        mime,
                    });
                }

                // Directories first, then alphabetical
                entries.sort_by(|a, b| {
                    b.is_dir
                        .cmp(&a.is_dir)
                        .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                });

                Ok((entries, share.can_read, share.can_write))
            }
        }
    }

    pub fn stat(&self, virtual_path: &str) -> Result<FileEntry, VfsError> {
        match self.resolve(virtual_path)? {
            ResolvedPath::Root => Ok(FileEntry {
                name: "/".to_string(),
                path: "/".to_string(),
                is_dir: true,
                size: 0,
                modified_ts: Utc::now().timestamp(),
                can_read: true,
                can_write: false,
                mime: "inode/directory".to_string(),
            }),
            ResolvedPath::Real {
                share,
                real_path,
                virtual_path: norm,
            } => {
                if !share.can_read {
                    return Err(VfsError::PermissionDenied(format!(
                        "Read permission disabled for '{}'",
                        share.name
                    )));
                }
                if !real_path.exists() {
                    return Err(VfsError::NotFound(norm));
                }
                let meta = std::fs::metadata(&real_path)?;
                let is_dir = meta.is_dir();
                let name = Path::new(&norm)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| share.name.clone());
                let mod_ts = meta
                    .modified()
                    .map(|t| DateTime::<Utc>::from(t).timestamp())
                    .unwrap_or(0);
                let mime = if is_dir {
                    "inode/directory".to_string()
                } else {
                    mime_guess::from_path(&name)
                        .first_or_octet_stream()
                        .essence_str()
                        .to_string()
                };
                Ok(FileEntry {
                    name,
                    path: norm,
                    is_dir,
                    size: if is_dir { 0 } else { meta.len() },
                    modified_ts: mod_ts,
                    can_read: share.can_read,
                    can_write: share.can_write,
                    mime,
                })
            }
        }
    }

    pub fn resolve_for_read(&self, virtual_path: &str) -> Result<PathBuf, VfsError> {
        match self.resolve(virtual_path)? {
            ResolvedPath::Root => Err(VfsError::InvalidPath("Cannot read root as file".into())),
            ResolvedPath::Real {
                share,
                real_path,
                virtual_path: norm,
            } => {
                if !share.can_read {
                    return Err(VfsError::PermissionDenied(format!(
                        "Read permission disabled for '{}'",
                        share.name
                    )));
                }
                if !real_path.exists() {
                    return Err(VfsError::NotFound(norm));
                }
                if real_path.is_dir() {
                    return Err(VfsError::InvalidPath(format!("'{}' is a directory", norm)));
                }
                Ok(real_path)
            }
        }
    }

    pub fn resolve_for_write(&self, virtual_path: &str) -> Result<PathBuf, VfsError> {
        match self.resolve(virtual_path)? {
            ResolvedPath::Root => Err(VfsError::PermissionDenied(
                "Cannot write directly to virtual root".into(),
            )),
            ResolvedPath::Real {
                share,
                real_path,
                virtual_path: norm,
            } => {
                if !share.can_write {
                    return Err(VfsError::PermissionDenied(format!(
                        "Write permission disabled for '{}'",
                        share.name
                    )));
                }
                // Prevent overwriting the share root mount point itself
                let canonical_root = std::fs::canonicalize(&share.path)?;
                if real_path == canonical_root {
                    return Err(VfsError::PermissionDenied(format!(
                        "Cannot overwrite share mount root '{}'",
                        norm
                    )));
                }
                if let Some(parent) = real_path.parent() {
                    if !parent.exists() {
                        return Err(VfsError::NotFound(
                            "Parent directory does not exist".into(),
                        ));
                    }
                }
                Ok(real_path)
            }
        }
    }

    pub fn create_dir(&self, virtual_path: &str) -> Result<(), VfsError> {
        let real = self.resolve_for_write(virtual_path)?;
        if real.exists() {
            return Err(VfsError::AlreadyExists(virtual_path.to_string()));
        }
        std::fs::create_dir(&real)?;
        Ok(())
    }

    pub fn delete(&self, virtual_path: &str) -> Result<(), VfsError> {
        let real = self.resolve_for_write(virtual_path)?;
        if !real.exists() {
            return Err(VfsError::NotFound(virtual_path.to_string()));
        }
        if real.is_dir() {
            std::fs::remove_dir_all(&real)?;
        } else {
            std::fs::remove_file(&real)?;
        }
        Ok(())
    }

    pub fn remove_empty_dir(&self, virtual_path: &str) -> Result<(), VfsError> {
        let real = self.resolve_for_write(virtual_path)?;
        if !real.exists() {
            return Err(VfsError::NotFound(virtual_path.to_string()));
        }
        std::fs::remove_dir(&real)?;
        Ok(())
    }

    pub fn rename(&self, from_vpath: &str, to_vpath: &str) -> Result<(), VfsError> {
        let from_real = self.resolve_for_write(from_vpath)?;
        let to_real = self.resolve_for_write(to_vpath)?;
        if !from_real.exists() {
            return Err(VfsError::NotFound(from_vpath.to_string()));
        }
        std::fs::rename(&from_real, &to_real)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn test_vfs_permissions_and_sandboxing() {
        let tmp = std::env::temp_dir().join(format!("lanvault_vfs_test_{}", uuid::Uuid::new_v4()));
        let ro_dir = tmp.join("readonly");
        let rw_dir = tmp.join("readwrite");
        fs::create_dir_all(&ro_dir).unwrap();
        fs::create_dir_all(&rw_dir).unwrap();
        fs::write(ro_dir.join("hello.txt"), b"hello").unwrap();

        let vfs = VirtualFs::new(vec![
            SharedFolder::new("RO", ro_dir.clone(), true, false),
            SharedFolder::new("RW", rw_dir.clone(), true, true),
        ]);

        // Root lists both shares
        let (root_entries, can_r, can_w) = vfs.list_dir("/").unwrap();
        assert_eq!(root_entries.len(), 2);
        assert!(can_r && !can_w);

        // Read allowed on RO
        assert!(vfs.resolve_for_read("/RO/hello.txt").is_ok());
        // Write denied on RO
        assert!(matches!(
            vfs.resolve_for_write("/RO/new.txt"),
            Err(VfsError::PermissionDenied(_))
        ));

        // Write allowed on RW
        let target = vfs.resolve_for_write("/RW/test.txt").unwrap();
        fs::write(&target, b"ok").unwrap();
        assert!(vfs.resolve_for_read("/RW/test.txt").is_ok());

        // Path traversal blocked
        let norm = VirtualFs::normalize_virtual_path("/RW", "../../etc/passwd");
        assert_eq!(norm, "/etc/passwd");
        assert!(matches!(vfs.resolve(&norm), Err(VfsError::NotFound(_))));

        // Create dir, rename, delete
        vfs.create_dir("/RW/sub").unwrap();
        vfs.rename("/RW/test.txt", "/RW/sub/moved.txt").unwrap();
        assert!(vfs.resolve_for_read("/RW/sub/moved.txt").is_ok());
        vfs.delete("/RW/sub").unwrap();
        assert!(!rw_dir.join("sub").exists());

        let _ = fs::remove_dir_all(&tmp);
    }
}
