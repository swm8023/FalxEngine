use crate::foundation::{Error, Result, binary::content_version, ensure};
use std::{collections::HashMap, future::Future, pin::Pin, sync::Mutex};

pub type IoFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + 'a>>;
#[derive(Debug, Clone)]
pub struct Metadata {
    pub length: u64,
    pub version: String,
    pub writable: bool,
}
pub trait FileSystem {
    fn metadata<'a>(&'a self, path: &'a str) -> IoFuture<'a, Metadata>;
    fn read_range<'a>(&'a self, path: &'a str, offset: u64, length: u32) -> IoFuture<'a, Vec<u8>>;
    fn write<'a>(
        &'a self,
        path: &'a str,
        bytes: &'a [u8],
        expected: Option<&'a str>,
    ) -> IoFuture<'a, ()>;
    fn list<'a>(&'a self, _prefix: &'a str) -> IoFuture<'a, Vec<String>> {
        Box::pin(async { Err(Error("directory listing unsupported".into())) })
    }
    fn remove<'a>(&'a self, _path: &'a str) -> IoFuture<'a, ()> {
        Box::pin(async { Err(Error("file deletion unsupported".into())) })
    }
    fn read_all<'a>(&'a self, path: &'a str) -> IoFuture<'a, Vec<u8>> {
        Box::pin(async move {
            let meta = self.metadata(path).await?;
            let len = u32::try_from(meta.length)
                .map_err(|_| Error("file exceeds single read limit".into()))?;
            self.read_range(path, 0, len).await
        })
    }
}
pub fn validate_path(path: &str) -> Result<()> {
    ensure(
        !path.is_empty()
            && !path.contains(['\\', ':', '\0'])
            && !path.starts_with('/')
            && path
                .split('/')
                .all(|p| !p.is_empty() && p != ".." && p != "."),
        "invalid relative file path",
    )
}

/// Prefix-based virtual file system router dispatching logical relative paths to the
/// longest matching mounted `FileSystem` backend.
#[derive(Default)]
pub struct VfsRouter {
    mounts: Vec<(String, Box<dyn FileSystem + Send + Sync>)>,
}

impl VfsRouter {
    pub fn mount(
        &mut self,
        prefix: impl Into<String>,
        fs: Box<dyn FileSystem + Send + Sync>,
    ) {
        let normalized = prefix.into().trim_matches('/').to_owned();
        self.mounts.retain(|(existing, _)| existing != &normalized);
        self.mounts.push((normalized, fs));
        // Longest prefix wins; empty root prefix ("") is always checked last.
        self.mounts
            .sort_by_key(|(p, _)| std::cmp::Reverse(p.len()));
    }

    fn resolve<'a>(&'a self, path: &'a str) -> Result<(&'a dyn FileSystem, &'a str)> {
        validate_path(path)?;
        for (prefix, fs) in &self.mounts {
            if prefix.is_empty() {
                return Ok((fs.as_ref(), path));
            }
            if let Some(rest) = path.strip_prefix(prefix.as_str())
                && let Some(stripped) = rest.strip_prefix('/')
                && !stripped.is_empty()
            {
                return Ok((fs.as_ref(), stripped));
            }
        }
        Err(Error(format!("no VFS mount matches path: {path}")))
    }
}

impl FileSystem for VfsRouter {
    fn metadata<'a>(&'a self, path: &'a str) -> IoFuture<'a, Metadata> {
        Box::pin(async move {
            let (fs, rel) = self.resolve(path)?;
            fs.metadata(rel).await
        })
    }

    fn read_range<'a>(&'a self, path: &'a str, offset: u64, length: u32) -> IoFuture<'a, Vec<u8>> {
        Box::pin(async move {
            let (fs, rel) = self.resolve(path)?;
            fs.read_range(rel, offset, length).await
        })
    }

    fn write<'a>(
        &'a self,
        path: &'a str,
        bytes: &'a [u8],
        expected: Option<&'a str>,
    ) -> IoFuture<'a, ()> {
        Box::pin(async move {
            let (fs, rel) = self.resolve(path)?;
            fs.write(rel, bytes, expected).await
        })
    }

    fn remove<'a>(&'a self, path: &'a str) -> IoFuture<'a, ()> {
        Box::pin(async move {
            let (fs, rel) = self.resolve(path)?;
            fs.remove(rel).await
        })
    }

    fn read_all<'a>(&'a self, path: &'a str) -> IoFuture<'a, Vec<u8>> {
        Box::pin(async move {
            let (fs, rel) = self.resolve(path)?;
            fs.read_all(rel).await
        })
    }
}
#[derive(Default)]
pub struct MemoryFileSystem {
    files: Mutex<HashMap<String, Vec<u8>>>,
}
impl MemoryFileSystem {
    pub fn from_file(path: &str, bytes: Vec<u8>) -> Self {
        Self {
            files: Mutex::new(HashMap::from([(path.to_owned(), bytes)])),
        }
    }
    pub fn insert(&self, path: &str, bytes: Vec<u8>) {
        self.files.lock().unwrap().insert(path.to_owned(), bytes);
    }
}
impl FileSystem for MemoryFileSystem {
    fn metadata<'a>(&'a self, path: &'a str) -> IoFuture<'a, Metadata> {
        Box::pin(async move {
            let files = self.files.lock().unwrap();
            let b = files
                .get(path)
                .ok_or_else(|| Error("file not found".into()))?;
            Ok(Metadata {
                length: b.len() as u64,
                version: content_version(b),
                writable: true,
            })
        })
    }
    fn read_range<'a>(&'a self, path: &'a str, offset: u64, length: u32) -> IoFuture<'a, Vec<u8>> {
        Box::pin(async move {
            let files = self.files.lock().unwrap();
            let b = files
                .get(path)
                .ok_or_else(|| Error("file not found".into()))?;
            let end = offset
                .checked_add(length as u64)
                .ok_or_else(|| Error("range overflow".into()))?;
            ensure(end <= b.len() as u64, "read range outside file")?;
            Ok(b[offset as usize..end as usize].to_vec())
        })
    }
    fn write<'a>(
        &'a self,
        path: &'a str,
        bytes: &'a [u8],
        expected: Option<&'a str>,
    ) -> IoFuture<'a, ()> {
        Box::pin(async move {
            validate_path(path)?;
            let mut files = self.files.lock().unwrap();
            if let Some(version) = expected {
                ensure(
                    files
                        .get(path)
                        .is_some_and(|b| content_version(b) == version),
                    "file version conflict",
                )?;
            }
            files.insert(path.to_owned(), bytes.to_vec());
            Ok(())
        })
    }
    fn list<'a>(&'a self, prefix: &'a str) -> IoFuture<'a, Vec<String>> {
        Box::pin(async move {
            let files = self.files.lock().unwrap();
            let mut out: Vec<_> = files
                .keys()
                .filter(|k| {
                    prefix.is_empty()
                        || k.as_str() == prefix
                        || k.starts_with(&format!("{prefix}/"))
                })
                .cloned()
                .collect();
            out.sort();
            Ok(out)
        })
    }
    fn remove<'a>(&'a self, path: &'a str) -> IoFuture<'a, ()> {
        Box::pin(async move {
            validate_path(path)?;
            self.files
                .lock()
                .unwrap()
                .remove(path)
                .ok_or_else(|| Error("file not found".into()))?;
            Ok(())
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub struct LocalFileSystem {
    root: std::path::PathBuf,
}
#[cfg(not(target_arch = "wasm32"))]
impl LocalFileSystem {
    pub fn new(root: impl AsRef<std::path::Path>) -> Result<Self> {
        Ok(Self {
            root: root.as_ref().canonicalize()?,
        })
    }
    pub fn open_read_only(&self, path: &str) -> Result<FileSlice> {
        let file = std::fs::File::open(self.path(path)?)?;
        let length = file.metadata()?.len();
        FileSlice::new(path, file, 0, length)
    }
    fn path(&self, path: &str) -> Result<std::path::PathBuf> {
        validate_path(path)?;
        let resolved = self.root.join(path).canonicalize()?;
        ensure(resolved.starts_with(&self.root), "file outside local root")?;
        Ok(resolved)
    }
}
#[cfg(not(target_arch = "wasm32"))]
fn local_metadata(meta: std::fs::Metadata) -> Result<Metadata> {
    let changed = meta
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| Error(e.to_string()))?
        .as_nanos();
    Ok(Metadata {
        length: meta.len(),
        version: format!("{}-{changed}", meta.len()),
        writable: !meta.permissions().readonly(),
    })
}

/// A single open package, possibly a stored entry inside a larger file (APK).
/// Keep index and payload reads on the same handle for the life of the mount.
#[cfg(not(target_arch = "wasm32"))]
pub struct FileSlice {
    path: String,
    file: std::fs::File,
    start: u64,
    length: u64,
    #[cfg(not(unix))]
    cursor: Mutex<()>,
}

#[cfg(not(target_arch = "wasm32"))]
impl FileSlice {
    pub fn new(path: &str, file: std::fs::File, start: u64, length: u64) -> Result<Self> {
        validate_path(path)?;
        let size = file.metadata()?.len();
        ensure(
            start.checked_add(length).is_some_and(|end| end <= size),
            "slice outside file",
        )?;
        Ok(Self {
            path: path.into(),
            file,
            start,
            length,
            #[cfg(not(unix))]
            cursor: Mutex::new(()),
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl FileSystem for FileSlice {
    fn metadata<'a>(&'a self, path: &'a str) -> IoFuture<'a, Metadata> {
        Box::pin(async move {
            ensure(path == self.path, "unknown file slice")?;
            let mut meta = local_metadata(self.file.metadata()?)?;
            meta.length = self.length;
            meta.writable = false;
            Ok(meta)
        })
    }
    fn read_range<'a>(&'a self, path: &'a str, offset: u64, length: u32) -> IoFuture<'a, Vec<u8>> {
        Box::pin(async move {
            ensure(path == self.path, "unknown file slice")?;
            ensure(
                offset
                    .checked_add(length as u64)
                    .is_some_and(|end| end <= self.length),
                "read range outside file slice",
            )?;
            let mut bytes = vec![0; length as usize];
            let position = self.start + offset;
            #[cfg(unix)]
            {
                use std::os::unix::fs::FileExt;
                self.file.read_exact_at(&mut bytes, position)?;
            }
            #[cfg(not(unix))]
            {
                // The file cursor is shared. Release it before hashing or decoding.
                use std::io::{Read, Seek, SeekFrom};
                let _guard = self.cursor.lock().unwrap();
                let mut file = &self.file;
                file.seek(SeekFrom::Start(position))?;
                file.read_exact(&mut bytes)?;
            }
            Ok(bytes)
        })
    }
    fn write<'a>(
        &'a self,
        _path: &'a str,
        _bytes: &'a [u8],
        _expected: Option<&'a str>,
    ) -> IoFuture<'a, ()> {
        Box::pin(async { Err(Error("file slice is read-only".into())) })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl FileSystem for LocalFileSystem {
    fn metadata<'a>(&'a self, path: &'a str) -> IoFuture<'a, Metadata> {
        Box::pin(async move { local_metadata(std::fs::metadata(self.path(path)?)?) })
    }
    fn read_range<'a>(&'a self, path: &'a str, offset: u64, length: u32) -> IoFuture<'a, Vec<u8>> {
        Box::pin(async move {
            use std::io::{Read, Seek, SeekFrom};
            let mut file = std::fs::File::open(self.path(path)?)?;
            ensure(
                offset
                    .checked_add(length as u64)
                    .is_some_and(|n| n <= file.metadata().map(|m| m.len()).unwrap_or(0)),
                "read range outside file",
            )?;
            file.seek(SeekFrom::Start(offset))?;
            let mut bytes = vec![0; length as usize];
            file.read_exact(&mut bytes)?;
            Ok(bytes)
        })
    }
    fn write<'a>(
        &'a self,
        path: &'a str,
        bytes: &'a [u8],
        expected: Option<&'a str>,
    ) -> IoFuture<'a, ()> {
        Box::pin(async move {
            validate_path(path)?;
            if let Some(version) = expected {
                ensure(
                    self.metadata(path).await?.version == version,
                    "file version conflict",
                )?;
            }
            let destination = self.root.join(path);
            let destination = match destination.symlink_metadata() {
                Ok(_) => self.path(path)?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => destination,
                Err(e) => return Err(e.into()),
            };
            let parent = destination
                .parent()
                .ok_or_else(|| Error("missing parent".into()))?;
            if !parent.exists() {
                std::fs::create_dir_all(parent)?;
            }
            let parent = parent.canonicalize()?;
            ensure(parent.starts_with(&self.root), "file outside local root")?;
            std::fs::write(destination, bytes)?;
            Ok(())
        })
    }
    fn list<'a>(&'a self, prefix: &'a str) -> IoFuture<'a, Vec<String>> {
        Box::pin(async move {
            let start = if prefix.is_empty() {
                self.root.clone()
            } else {
                validate_path(prefix)?;
                let p = self.root.join(prefix);
                if !p.exists() {
                    return Ok(Vec::new());
                }
                let p = p.canonicalize()?;
                ensure(p.starts_with(&self.root), "directory outside local root")?;
                p
            };
            let mut pending = vec![start];
            let mut out = Vec::new();
            while let Some(dir) = pending.pop() {
                for entry in std::fs::read_dir(&dir)? {
                    let entry = entry?;
                    let ft = entry.file_type()?;
                    let path = entry.path();
                    if ft.is_dir() {
                        let canonical = path.canonicalize()?;
                        if canonical.starts_with(&self.root) {
                            pending.push(canonical);
                        }
                    } else if ft.is_file() {
                        let rel = path
                            .strip_prefix(&self.root)
                            .map_err(|e| Error(e.to_string()))?
                            .to_str()
                            .ok_or_else(|| Error("non-UTF8 path".into()))?
                            .replace('\\', "/");
                        out.push(rel);
                    }
                }
            }
            out.sort();
            Ok(out)
        })
    }
    fn remove<'a>(&'a self, path: &'a str) -> IoFuture<'a, ()> {
        Box::pin(async move {
            let resolved = self.path(path)?;
            std::fs::remove_file(resolved)?;
            Ok(())
        })
    }
}

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::*;
    use crate::foundation::binary::Reader;
    #[derive(Clone, Copy)]
    pub struct HttpFileSystem {
        pub mount: u32,
    }
    #[derive(Clone, Copy)]
    pub struct LocalFileSystem {
        pub mount: u32,
    }
    async fn meta(mount: u32, path: &str) -> Result<Metadata> {
        validate_path(path)?;
        let bytes = crate::platform::browser::Request::start(mount, 0, path, 0, 0, &[], "").await?;
        let mut r = Reader::new(&bytes);
        let result = Metadata {
            length: r.u64()?,
            version: r.string(1024)?,
            writable: r.u32()? != 0,
        };
        r.done()?;
        Ok(result)
    }
    async fn read(mount: u32, path: &str, offset: u64, length: u32) -> Result<Vec<u8>> {
        validate_path(path)?;
        let offset = u32::try_from(offset)
            .map_err(|_| Error("browser file offset exceeds v1 limit".into()))?;
        let bytes =
            crate::platform::browser::Request::start(mount, 1, path, offset, length, &[], "")
                .await?;
        ensure(bytes.len() == length as usize, "truncated file range")?;
        Ok(bytes)
    }
    macro_rules! implementation {
        ($type:ty) => {
            impl FileSystem for $type {
                fn metadata<'a>(&'a self, path: &'a str) -> IoFuture<'a, Metadata> {
                    Box::pin(meta(self.mount, path))
                }
                fn read_range<'a>(
                    &'a self,
                    path: &'a str,
                    offset: u64,
                    length: u32,
                ) -> IoFuture<'a, Vec<u8>> {
                    Box::pin(read(self.mount, path, offset, length))
                }
                fn read_all<'a>(&'a self, path: &'a str) -> IoFuture<'a, Vec<u8>> {
                    Box::pin(async move {
                        validate_path(path)?;
                        crate::platform::browser::Request::start(
                            self.mount,
                            3,
                            path,
                            0,
                            0,
                            &[],
                            "",
                        )
                        .await
                    })
                }
                fn write<'a>(
                    &'a self,
                    path: &'a str,
                    bytes: &'a [u8],
                    expected: Option<&'a str>,
                ) -> IoFuture<'a, ()> {
                    Box::pin(async move {
                        validate_path(path)?;
                        crate::platform::browser::Request::start(
                            self.mount,
                            2,
                            path,
                            0,
                            0,
                            bytes,
                            expected.unwrap_or(""),
                        )
                        .await?;
                        Ok(())
                    })
                }
            }
        };
    }
    implementation!(HttpFileSystem);
    implementation!(LocalFileSystem);
}
#[cfg(target_arch = "wasm32")]
pub use browser::{HttpFileSystem, LocalFileSystem};

pub fn ready<T>(future: impl Future<Output = Result<T>>) -> Result<T> {
    use std::task::{Context, Poll, Waker};
    match std::pin::pin!(future)
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(result) => result,
        Poll::Pending => Err(Error("operation requires asynchronous host polling".into())),
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    #[test]
    fn local_ranges_and_version_conflicts_use_real_files() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("falx-filesystem-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let fs = LocalFileSystem::new(&root).unwrap();
        ready(fs.write("sample.bin", b"abcdef", None)).unwrap();
        let first = ready(fs.metadata("sample.bin")).unwrap();
        assert_eq!(ready(fs.read_range("sample.bin", 2, 3)).unwrap(), b"cde");
        assert!(ready(fs.read_range("sample.bin", 5, 2)).is_err());
        ready(fs.write("sample.bin", b"different", Some(&first.version))).unwrap();
        assert!(ready(fs.write("sample.bin", b"overwrite", Some(&first.version))).is_err());
        assert!(ready(fs.write("../outside.bin", b"data", None)).is_err());
        assert_eq!(
            std::fs::read(root.join("sample.bin")).unwrap(),
            b"different"
        );
        std::fs::remove_file(root.join("sample.bin")).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn mounted_file_ranges_are_relative_bounded_and_stable_across_threads() {
        let root = std::env::temp_dir().join(format!("falx-mount-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("test.apk");
        std::fs::write(&path, b"headabcdefghTAIL").unwrap();
        let open = || std::fs::File::open(&path).unwrap();
        assert!(FileSlice::new("game.fpak", open(), u64::MAX, 1).is_err());
        assert!(FileSlice::new("game.fpak", open(), 4, 13).is_err());
        let slice = FileSlice::new("game.fpak", open(), 4, 8).unwrap();
        let meta = ready(slice.metadata("game.fpak")).unwrap();
        assert_eq!(meta.length, 8);
        assert!(!meta.writable);
        assert!(ready(slice.read_range("other.fpak", 0, 1)).is_err());
        assert!(ready(slice.read_range("game.fpak", 7, 2)).is_err());
        assert!(ready(slice.read_range("game.fpak", u64::MAX, 1)).is_err());
        assert!(ready(slice.write("game.fpak", b"x", None)).is_err());
        std::thread::scope(|scope| {
            for i in 0..6 {
                let slice = &slice;
                scope.spawn(move || {
                    for _ in 0..32 {
                        let bytes = ready(slice.read_range("game.fpak", i, 3)).unwrap();
                        assert_eq!(bytes, &b"abcdefgh"[i as usize..i as usize + 3]);
                    }
                });
            }
        });
        drop(slice);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn vfs_router_routes_longest_prefix_and_rejects_invalid_paths() {
        let mut router = VfsRouter::default();
        router.mount(
            "",
            Box::new(MemoryFileSystem::from_file("index.html", b"root".to_vec())),
        );
        router.mount(
            ".falx/cache/web",
            Box::new(MemoryFileSystem::from_file("a.fcook", b"cooked".to_vec())),
        );
        assert_eq!(ready(router.read_all("index.html")).unwrap(), b"root");
        assert_eq!(
            ready(router.read_all(".falx/cache/web/a.fcook")).unwrap(),
            b"cooked"
        );
        assert!(ready(router.read_all("../escape")).is_err());
        assert!(ready(router.read_all(".falx/cache/web/missing.fcook")).is_err());
    }
}
