use falx_runtime::{
    filesystem::validate_path,
    foundation::{
        Error, Result,
        binary::{Sha256, hex_encode, sha256},
        ensure,
    },
};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

/// On-demand workspace file abstraction decoupling scanning and cooking from in-memory maps.
pub trait WorkspaceStore: Send + Sync {
    /// Lists relative forward-slash paths of project files (excluding `.falx/cache/`,
    /// `.falx/thumbnails/`, and dotfiles/dotdirs other than `.falx/`).
    fn list_files(&self) -> Result<Vec<String>>;
    fn exists(&self, rel_path: &str) -> bool;
    fn file_len(&self, rel_path: &str) -> Result<u64>;
    fn read_file(&self, rel_path: &str) -> Result<Vec<u8>>;
    fn write_file_atomic(&self, rel_path: &str, bytes: &[u8]) -> Result<()>;
    /// Content-addressed indices can be shared across independent map builds.
    /// Avoid replacing a verified immutable file, including on a repair retry.
    fn publish_immutable(&self, rel_path: &str, bytes: &[u8]) -> Result<()> {
        if self.read_file(rel_path).is_ok_and(|old| old == bytes) {
            return Ok(());
        }
        self.write_file_atomic(rel_path, bytes)
    }
    fn remove_file(&self, rel_path: &str) -> Result<()>;
    /// Computes the 16-byte (32 hex char) SHA-256 prefix without requiring full in-memory storage.
    fn file_hash_prefix(&self, rel_path: &str) -> Result<String>;
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Disk-backed workspace store with streaming SHA-256 and atomic temporary-file writes.
/// Reads heavy source files strictly on demand with no whole-project memory cap.
pub struct DiskWorkspaceStore {
    root: PathBuf,
}

impl DiskWorkspaceStore {
    pub fn new(root: impl AsRef<Path>) -> Result<Self> {
        let canonical = root.as_ref().canonicalize()?;
        ensure(
            canonical.is_dir(),
            &format!("workspace root is not a directory: {}", canonical.display()),
        )?;
        Ok(Self { root: canonical })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Verify a cached file without allocating its full contents.
    pub fn file_digest(&self, rel_path: &str) -> Result<[u8; 32]> {
        let mut file = fs::File::open(self.resolve_existing(rel_path)?)?;
        let mut hasher = Sha256::new();
        let mut buf = [0_u8; 64 * 1024];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(hasher.finalize())
    }

    fn resolve_existing(&self, rel_path: &str) -> Result<PathBuf> {
        validate_path(rel_path)?;
        let candidate = self.root.join(rel_path);
        let canonical = candidate.canonicalize()?;
        ensure(
            canonical.starts_with(&self.root),
            &format!("path escapes workspace root: {rel_path}"),
        )?;
        Ok(canonical)
    }

    fn resolve_for_write(&self, rel_path: &str) -> Result<PathBuf> {
        validate_path(rel_path)?;
        let dest = self.root.join(rel_path);
        let parent = dest
            .parent()
            .ok_or_else(|| Error(format!("missing parent directory for {rel_path}")))?;
        if !parent.exists() {
            fs::create_dir_all(parent)?;
        }
        let canonical_parent = parent.canonicalize()?;
        ensure(
            canonical_parent.starts_with(&self.root),
            &format!("write path escapes workspace root: {rel_path}"),
        )?;
        if dest.symlink_metadata().is_ok() {
            let existing = dest.canonicalize()?;
            ensure(
                existing.starts_with(&self.root),
                &format!("existing write target escapes workspace root: {rel_path}"),
            )?;
        }
        let file_name = dest
            .file_name()
            .ok_or_else(|| Error(format!("invalid file name for {rel_path}")))?;
        Ok(canonical_parent.join(file_name))
    }
}

impl WorkspaceStore for DiskWorkspaceStore {
    fn list_files(&self) -> Result<Vec<String>> {
        let mut pending = vec![self.root.clone()];
        let mut visited = HashSet::from([self.root.clone()]);
        let mut out = Vec::new();
        while let Some(dir) = pending.pop() {
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let fname = entry.file_name();
                let name_lossy = fname.to_string_lossy();
                let path = entry.path();
                let rel = path
                    .strip_prefix(&self.root)
                    .map_err(|e| Error(e.to_string()))?
                    .to_str()
                    .ok_or_else(|| Error("non UTF-8 project path".into()))?
                    .replace('\\', "/");
                if matches!(rel.as_str(), ".falx/cache" | ".falx/thumbnails") {
                    continue;
                }
                if name_lossy.starts_with('.') && rel != ".falx" && !rel.starts_with(".falx/") {
                    continue;
                }
                let kind = entry.file_type()?;
                if kind.is_dir() {
                    let canonical = path.canonicalize()?;
                    if canonical.starts_with(&self.root) && visited.insert(canonical) {
                        pending.push(path);
                    }
                } else if kind.is_file() {
                    out.push(rel);
                }
            }
        }
        out.sort();
        Ok(out)
    }

    fn exists(&self, rel_path: &str) -> bool {
        self.resolve_existing(rel_path)
            .map(|p| p.is_file())
            .unwrap_or(false)
    }

    fn file_len(&self, rel_path: &str) -> Result<u64> {
        let path = self.resolve_existing(rel_path)?;
        Ok(fs::metadata(path)?.len())
    }

    fn read_file(&self, rel_path: &str) -> Result<Vec<u8>> {
        let path = self.resolve_existing(rel_path)?;
        Ok(fs::read(path)?)
    }

    fn write_file_atomic(&self, rel_path: &str, bytes: &[u8]) -> Result<()> {
        let dest = self.resolve_for_write(rel_path)?;
        let parent = dest
            .parent()
            .ok_or_else(|| Error(format!("missing parent directory for {rel_path}")))?;
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(".falx-tmp-{}-{seq}", std::process::id()));
        let write_res = (|| -> std::io::Result<()> {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(bytes)?;
            f.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp);
            return Err(err.into());
        }
        if let Err(err) = fs::rename(&tmp, &dest) {
            let _ = fs::remove_file(&tmp);
            return Err(err.into());
        }
        Ok(())
    }

    fn remove_file(&self, rel_path: &str) -> Result<()> {
        let path = self.resolve_existing(rel_path)?;
        fs::remove_file(path)?;
        Ok(())
    }

    fn file_hash_prefix(&self, rel_path: &str) -> Result<String> {
        Ok(hex_encode(&self.file_digest(rel_path)?[..16]))
    }
}

/// In-memory workspace store for unit tests and lightweight tooling.
#[derive(Default)]
pub struct MemoryWorkspaceStore {
    files: Mutex<BTreeMap<String, Vec<u8>>>,
}

impl MemoryWorkspaceStore {
    pub fn from_files(files: BTreeMap<String, Vec<u8>>) -> Self {
        Self {
            files: Mutex::new(files),
        }
    }

    pub fn into_files(self) -> BTreeMap<String, Vec<u8>> {
        self.files.into_inner().unwrap()
    }

    pub fn snapshot(&self) -> BTreeMap<String, Vec<u8>> {
        self.files.lock().unwrap().clone()
    }
}

impl WorkspaceStore for MemoryWorkspaceStore {
    fn list_files(&self) -> Result<Vec<String>> {
        let guard = self.files.lock().unwrap();
        let mut out: Vec<String> = guard
            .keys()
            .filter(|rel| !rel.starts_with(".falx/cache/") && !rel.starts_with(".falx/thumbnails/"))
            .cloned()
            .collect();
        out.sort();
        Ok(out)
    }

    fn exists(&self, rel_path: &str) -> bool {
        validate_path(rel_path).is_ok() && self.files.lock().unwrap().contains_key(rel_path)
    }

    fn file_len(&self, rel_path: &str) -> Result<u64> {
        validate_path(rel_path)?;
        let guard = self.files.lock().unwrap();
        let bytes = guard
            .get(rel_path)
            .ok_or_else(|| Error(format!("file not found: {rel_path}")))?;
        Ok(bytes.len() as u64)
    }

    fn read_file(&self, rel_path: &str) -> Result<Vec<u8>> {
        validate_path(rel_path)?;
        let guard = self.files.lock().unwrap();
        guard
            .get(rel_path)
            .cloned()
            .ok_or_else(|| Error(format!("file not found: {rel_path}")))
    }

    fn write_file_atomic(&self, rel_path: &str, bytes: &[u8]) -> Result<()> {
        validate_path(rel_path)?;
        self.files
            .lock()
            .unwrap()
            .insert(rel_path.to_owned(), bytes.to_vec());
        Ok(())
    }

    fn remove_file(&self, rel_path: &str) -> Result<()> {
        validate_path(rel_path)?;
        self.files
            .lock()
            .unwrap()
            .remove(rel_path)
            .ok_or_else(|| Error(format!("file not found: {rel_path}")))?;
        Ok(())
    }

    fn file_hash_prefix(&self, rel_path: &str) -> Result<String> {
        validate_path(rel_path)?;
        let guard = self.files.lock().unwrap();
        let bytes = guard
            .get(rel_path)
            .ok_or_else(|| Error(format!("file not found: {rel_path}")))?;
        Ok(hex_encode(&sha256(bytes)[..16]))
    }
}
