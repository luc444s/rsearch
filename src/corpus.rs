//! Recursive filesystem corpus: names are stored once as raw relative paths in
//! a chunked byte arena, so non-UTF-8 names survive and a million entries do
//! not pay one heap allocation + three pointers per path. Metadata is
//! deliberately not read during traversal.

use std::{
    ffi::{OsStr, OsString},
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

const FLAG_DIR: u16 = 1;
const FLAG_LOSSY: u16 = 2;
const CHUNK_SHIFT: u32 = 20;
const CHUNK_SIZE: usize = 1 << CHUNK_SHIFT;
const CHUNK_MASK: u32 = (CHUNK_SIZE as u32) - 1;

/// Compact entry: chunked arena offset (u32), path length (u16) and flags.
/// Otherwise the raw path lives exactly once in the arena below.
#[derive(Debug, Clone, Copy)]
pub struct RecursiveEntry {
    offset: u32,
    len: u16,
    flags: u16,
}

impl RecursiveEntry {
    pub fn is_dir(&self) -> bool {
        self.flags & FLAG_DIR != 0
    }
}

#[derive(Debug)]
struct PathArena {
    chunks: Vec<Vec<u8>>,
    current: Vec<u8>,
    current_index: u32,
}

impl PathArena {
    fn new() -> Self {
        Self {
            chunks: Vec::new(),
            current: Vec::with_capacity(CHUNK_SIZE),
            current_index: 0,
        }
    }

    fn push(&mut self, bytes: &[u8]) -> io::Result<(u32, u16)> {
        let len = u16::try_from(bytes.len()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "search path exceeds the 65535-byte arena entry limit",
            )
        })?;
        let max_chunk = u32::MAX >> CHUNK_SHIFT;
        if self.current.len() + bytes.len() > CHUNK_SIZE {
            if self.current_index >= max_chunk {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "search arena exceeds the 4 GiB offset limit",
                ));
            }
            self.seal_current();
        }
        if self.current_index > max_chunk {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "search arena exceeds the 4 GiB offset limit",
            ));
        }
        let pos = u32::try_from(self.current.len()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "search arena chunk overflow")
        })?;
        let offset = (self.current_index << CHUNK_SHIFT) | pos;
        self.current.extend_from_slice(bytes);
        Ok((offset, len))
    }

    fn seal_current(&mut self) {
        let finished = std::mem::replace(
            &mut self.current,
            Vec::with_capacity(CHUNK_SIZE),
        );
        if !finished.is_empty() {
            self.chunks.push(finished);
            self.current_index = self.chunks.len() as u32;
        }
    }

    fn seal(mut self) -> Self {
        if !self.current.is_empty() {
            self.current.shrink_to_fit();
            self.chunks.push(std::mem::replace(&mut self.current, Vec::new()));
        }
        self
    }

    fn get(&self, offset: u32, len: u16) -> &[u8] {
        let chunk = (offset >> CHUNK_SHIFT) as usize;
        let pos = (offset & CHUNK_MASK) as usize;
        &self.chunks[chunk][pos..pos + len as usize]
    }
}

#[derive(Debug)]
pub struct RecursiveCorpus {
    pub root: PathBuf,
    pub show_hidden: bool,
    pub entries: Vec<RecursiveEntry>,
    arena: PathArena,
    /// Rare non-UTF-8 display strings, keyed by arena offset (sorted).
    lossy: Vec<(u32, String)>,
}

fn os_str_from_bytes(bytes: &[u8]) -> &OsStr {
    // SAFETY: bytes came from OsStr::as_encoded_bytes during the scan.
    unsafe { OsStr::from_encoded_bytes_unchecked(bytes) }
}

fn os_string_from_bytes(bytes: Vec<u8>) -> OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(bytes)
    }
    #[cfg(not(unix))]
    {
        OsString::from(String::from_utf8_lossy(&bytes).into_owned())
    }
}

impl RecursiveCorpus {
    /// Iterative depth-first scan. Symlinked directories are not followed,
    /// avoiding cycles; every file and directory below `root` is included.
    /// The scan stops promptly when `cancelled` is set.
    pub fn scan(root: &Path, show_hidden: bool, cancelled: &AtomicBool) -> io::Result<Self> {
        let mut entries = Vec::new();
        let mut arena = PathArena::new();
        let mut lossy: Vec<(u32, String)> = Vec::new();
        let mut stack: Vec<(PathBuf, OsString)> =
            vec![(root.to_path_buf(), OsString::new())];
        let mut processed = 0usize;
        let mut relative_buf: Vec<u8> = Vec::with_capacity(256);

        while let Some((dir_path, dir_relative)) = stack.pop() {
            if cancelled.load(Ordering::Relaxed) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "search cancelled"));
            }
            let read_dir = match fs::read_dir(&dir_path) {
                Ok(read_dir) => read_dir,
                Err(_) => continue,
            };
            let mut children: Vec<(OsString, bool)> = Vec::new();
            for item in read_dir {
                if processed & 255 == 255 && cancelled.load(Ordering::Relaxed) {
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "search cancelled"));
                }
                processed += 1;
                let Ok(item) = item else { continue };
                let name = item.file_name();
                if !show_hidden && name.as_encoded_bytes().first() == Some(&b'.') {
                    continue;
                }
                let Ok(file_type) = item.file_type() else {
                    continue;
                };
                children.push((name, file_type.is_dir()));
            }
            children.sort_by(|a, b| a.0.as_encoded_bytes().cmp(b.0.as_encoded_bytes()));

            let mut subdirectories = Vec::new();
            let prefix = dir_relative.as_encoded_bytes();
            for (name, is_dir) in children {
                relative_buf.clear();
                if !prefix.is_empty() {
                    relative_buf.extend_from_slice(prefix);
                    relative_buf.push(b'/');
                }
                relative_buf.extend_from_slice(name.as_encoded_bytes());
                let valid_utf8 = std::str::from_utf8(&relative_buf).is_ok();
                let (offset, len) = arena.push(&relative_buf)?;
                let mut flags = 0;
                if is_dir {
                    flags |= FLAG_DIR;
                }
                if !valid_utf8 {
                    flags |= FLAG_LOSSY;
                    lossy.push((offset, String::from_utf8_lossy(&relative_buf).into_owned()));
                }
                if is_dir {
                    subdirectories.push((
                        dir_path.join(&name),
                        os_string_from_bytes(relative_buf.clone()),
                    ));
                }
                entries.push(RecursiveEntry { offset, len, flags });
            }
            // Push reversed so depth-first traversal visits sorted names.
            for (path, relative) in subdirectories.into_iter().rev() {
                stack.push((path, relative));
            }
        }
        Ok(Self {
            root: root.to_path_buf(),
            show_hidden,
            entries,
            arena: arena.seal(),
            lossy,
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn is_dir(&self, index: usize) -> bool {
        self.entries.get(index).is_some_and(RecursiveEntry::is_dir)
    }

    pub fn raw(&self, index: usize) -> Option<&[u8]> {
        let entry = self.entries.get(index)?;
        Some(self.arena.get(entry.offset, entry.len))
    }

    /// Display path (relative to root) without allocating for valid UTF-8.
    pub fn display(&self, index: usize) -> Option<&str> {
        let entry = *self.entries.get(index)?;
        if entry.flags & FLAG_LOSSY != 0 {
            self.lossy
                .binary_search_by_key(&entry.offset, |(offset, _)| *offset)
                .ok()
                .map(|position| self.lossy[position].1.as_str())
        } else {
            let bytes = self.arena.get(entry.offset, entry.len);
            // SAFETY: `FLAG_LOSSY` is only absent when the bytes were validated
            // with `std::str::from_utf8` during the scan and never mutated.
            Some(unsafe { std::str::from_utf8_unchecked(bytes) })
        }
    }

    pub fn file_name(&self, index: usize) -> Option<&OsStr> {
        let bytes = self.raw(index)?;
        Path::new(os_str_from_bytes(bytes)).file_name()
    }

    /// Reconstruct the full path only when an action needs it.
    pub fn path(&self, index: usize) -> Option<PathBuf> {
        let bytes = self.raw(index)?;
        Some(self.root.join(os_str_from_bytes(bytes)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_preserves_non_utf8_and_skips_hidden_when_requested() {
        let root = std::env::temp_dir().join(format!("rsearch-corpus-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join(".hidden"), b"x").unwrap();
        let raw = OsString::from_vec(b"non-utf8-\xff.txt".to_vec());
        fs::write(root.join(&raw), b"x").unwrap();
        fs::write(root.join("sub/file.txt"), b"x").unwrap();
        let cancel = AtomicBool::new(false);
        let visible = RecursiveCorpus::scan(&root, false, &cancel).unwrap();
        let displays: Vec<&str> = (0..visible.len())
            .filter_map(|index| visible.display(index))
            .collect();
        assert!(displays.iter().all(|name| *name != ".hidden"));
        let raw_index = (0..visible.len())
            .find(|index| visible.raw(*index) == Some(raw.as_bytes()))
            .expect("raw name preserved");
        assert!(visible.display(raw_index).unwrap().starts_with("non-utf8-"));
        assert!(displays.iter().any(|name| *name == "sub")
            || (0..visible.len()).any(|index| visible.is_dir(index) && visible.display(index) == Some("sub")));
        let all = RecursiveCorpus::scan(&root, true, &cancel).unwrap();
        assert_eq!(all.entries.len(), visible.entries.len() + 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn arena_rejects_offsets_past_u32_limit() {
        let mut arena = PathArena::new();
        arena.current_index = (u32::MAX >> CHUNK_SHIFT) + 1;
        let error = arena.push(b"x").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("4 GiB"));
        let mut arena = PathArena::new();
        let long = vec![b'a'; usize::from(u16::MAX) + 1];
        let error = arena.push(&long).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn arena_handles_paths_across_chunk_boundaries() {
        let cancel = AtomicBool::new(false);
        let root = std::env::temp_dir().join(format!("rsearch-arena-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mut dir = root.clone();
        for _ in 0..4 {
            dir = dir.join("d".repeat(200));
        }
        fs::create_dir_all(&dir).unwrap();
        // Nested long path (~1 KiB each) spills past the first 1 MiB chunk.
        for i in 0..1500 {
            let suffix = format!("file_{i:05}_{}.txt", "x".repeat(160));
            fs::write(dir.join(suffix), b"").unwrap();
        }
        let corpus = RecursiveCorpus::scan(&root, false, &cancel).unwrap();
        assert_eq!(corpus.len(), 1504);
        assert!(corpus.arena.chunks.len() >= 2);
        let last = corpus.len() - 1;
        let last_display = corpus.display(last).expect("last path crosses or follows chunk boundary");
        assert!(!last_display.is_empty());
        let path = corpus.path(last).unwrap();
        assert!(path.file_name().unwrap().to_string_lossy().starts_with("file_"));
        let _ = fs::remove_dir_all(&root);
    }
}
