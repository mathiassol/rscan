use super::{Entry, Kind};
use std::io;
use std::path::Path;
use std::time::UNIX_EPOCH;

pub fn read_dir(path: &Path, meta: bool) -> io::Result<Vec<Entry>> {
    let mut out = Vec::with_capacity(32);
    for ent in std::fs::read_dir(path)? {
        let Ok(ent) = ent else { continue };
        // file_type() comes from d_type – no stat syscall on Linux/macOS.
        let Ok(ft) = ent.file_type() else { continue };
        let kind = if ft.is_symlink() {
            Kind::Link
        } else if ft.is_dir() {
            Kind::Dir
        } else if ft.is_file() {
            Kind::File
        } else {
            Kind::Other
        };
        let (mut size, mut mtime) = (0, 0);
        if meta && kind == Kind::File {
            // DirEntry::metadata is a dirfd-relative fstatat/statx (lstat semantics).
            if let Ok(md) = ent.metadata() {
                size = md.len();
                mtime = md
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs());
            }
        }
        out.push(Entry {
            name: ent.file_name(),
            kind,
            size,
            mtime,
            cloud: false,
        });
    }
    Ok(out)
}
