//! Atomic writes that rename onto the resolved symlink target, so a linked file keeps its link.
#![cfg(unix)]

use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

const MAX_SYMLINK_HOPS: u32 = 40;
const TEMP_DIR_PREFIX: &str = "t3-write-";
const TEMP_DIR_MODE: u32 = 0o700;
const TEMP_FILE_MODE: u32 = 0o600;

/// Resolves symlink targets before renaming so writes preserve the link.
pub fn resolve_symlink_target(path: &Path) -> io::Result<PathBuf> {
    let mut current = absolutize(path);
    for _hop in 0..=MAX_SYMLINK_HOPS {
        let link = match fs::read_link(&current) {
            Ok(link) => link,
            // Missing (NotFound) or not a symlink (EINVAL): this is the target.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
                ) =>
            {
                return Ok(current);
            }
            Err(error) => return Err(error),
        };
        let raw_target = if link.is_absolute() {
            link.clone()
        } else {
            parent_of(&current).join(&link)
        };
        if let Some((traversal, remainder)) = traversal_prefix(&raw_target) {
            let directory = fs::canonicalize(&traversal)?;
            let mut remainder_path = OsString::from(".");
            remainder_path.push(&remainder);
            current = absolutize(&directory.join(remainder_path));
            continue;
        }
        // A relative target is relative to where the link really lives, which differs from its
        // lexical parent when that parent is itself a symlink.
        let lexical_parent = parent_of(&current);
        let link_directory =
            fs::canonicalize(&lexical_parent).unwrap_or_else(|_| lexical_parent.clone());
        current = absolutize(&link_directory.join(&link));
    }
    Err(io::Error::other("Too many levels of symbolic links"))
}

/// Writes `contents` to `path` atomically, preserving an existing target's mode and symlink.
pub fn write_file_string_atomically(path: &Path, contents: &str) -> io::Result<()> {
    let target = resolve_symlink_target(path)?;
    let target_directory = parent_of(&target);
    fs::create_dir_all(&target_directory)?;
    let temp_directory = create_temp_directory(&target_directory)?;
    let result = write_via_temp_directory(&temp_directory, &target, contents);
    // Cleanup failure must not fail a write that already landed.
    let _ = fs::remove_dir_all(&temp_directory);
    result
}

/// Creates a fresh temp file owner-only, before contents or final mode are applied.
fn create_temp_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(TEMP_FILE_MODE)
        .open(path)
}

fn write_via_temp_directory(
    temp_directory: &Path,
    target: &Path,
    contents: &str,
) -> io::Result<()> {
    let temp_path = temp_directory.join("contents.tmp");
    let mut file = create_temp_file(&temp_path)?;
    file.write_all(contents.as_bytes())?;
    let mode = match fs::metadata(target) {
        Ok(metadata) => metadata.mode() & 0o777,
        Err(error) if error.kind() == io::ErrorKind::NotFound => 0o600,
        Err(error) => return Err(error),
    };
    fs::set_permissions(&temp_path, fs::Permissions::from_mode(mode))?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temp_path, target)?;
    // Persists the rename. A directory without read access cannot be opened to sync, and
    // replacing in one needs only write and search access, so that save stands.
    sync_directory(&parent_of(target))
}

fn sync_directory(directory: &Path) -> io::Result<()> {
    match OpenOptions::new()
        .read(true)
        .open(directory)
        .and_then(|file| file.sync_all())
    {
        Ok(()) => Ok(()),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::PermissionDenied
                    | io::ErrorKind::InvalidInput
                    | io::ErrorKind::Unsupported
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn create_temp_directory(parent: &Path) -> io::Result<PathBuf> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    for attempt in 0..1000u32 {
        let candidate = parent.join(format!(
            "{TEMP_DIR_PREFIX}{}-{nanos}-{attempt}",
            std::process::id()
        ));
        match DirBuilder::new().mode(TEMP_DIR_MODE).create(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other("could not create a unique temp directory"))
}

/// Joins and lexically normalizes like Node's `path.resolve`, without touching the filesystem.
fn absolutize(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| path.to_path_buf(), |cwd| cwd.join(path))
    };
    lexical_normalize(&joined)
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            component => out.push(component.as_os_str()),
        }
    }
    out
}

fn parent_of(path: &Path) -> PathBuf {
    path.parent()
        .unwrap_or_else(|| Path::new("/"))
        .to_path_buf()
}

/// The prefix of `path` up to and including the last `..` segment, plus what follows it, like
/// the TS regex `/^.*\/\.\.(?=\/|$)/s`. Works on raw bytes so non-UTF-8 paths survive.
fn traversal_prefix(path: &Path) -> Option<(PathBuf, OsString)> {
    let bytes = path.as_os_str().as_bytes();
    let mut last: Option<usize> = None;
    let mut index = 0;
    while let Some(offset) = find_slash_dotdot(&bytes[index..]) {
        let end = index + offset + 3;
        if bytes.get(end).is_none_or(|next| *next == b'/') {
            last = Some(end);
        }
        index = end;
    }
    last.map(|end| {
        (
            PathBuf::from(OsStr::from_bytes(&bytes[..end])),
            OsString::from(OsStr::from_bytes(&bytes[end..])),
        )
    })
}

fn find_slash_dotdot(bytes: &[u8]) -> Option<usize> {
    bytes.windows(3).position(|window| window == b"/..")
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    fn no_temp_dirs(dir: &Path) {
        let leftovers: Vec<String> = fs::read_dir(dir)
            .expect("read temp dir")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(TEMP_DIR_PREFIX))
            .collect();
        assert!(leftovers.is_empty(), "temp dirs remain: {leftovers:?}");
    }

    #[test]
    fn new_file_is_owner_only() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("out.txt");
        write_file_string_atomically(&path, "hello")?;
        assert_eq!(fs::read_to_string(&path)?, "hello");
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
        no_temp_dirs(dir.path());
        Ok(())
    }

    #[test]
    fn replacing_keeps_existing_mode() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("out.txt");
        fs::write(&path, "old")?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640))?;
        write_file_string_atomically(&path, "new")?;
        assert_eq!(fs::read_to_string(&path)?, "new");
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o640);
        no_temp_dirs(dir.path());
        Ok(())
    }

    #[test]
    fn writing_through_symlink_updates_target() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("real.txt");
        fs::write(&target, "old")?;
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link)?;
        write_file_string_atomically(&link, "new")?;
        assert!(link.symlink_metadata()?.file_type().is_symlink());
        assert_eq!(fs::read_to_string(&target)?, "new");
        no_temp_dirs(dir.path());
        Ok(())
    }

    #[test]
    fn chain_of_41_links_errors() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("final.txt");
        fs::write(&target, "end")?;
        let mut link = target.clone();
        for index in 0..41 {
            let next = dir.path().join(format!("link-{index}"));
            std::os::unix::fs::symlink(&link, &next)?;
            link = next;
        }
        let error = resolve_symlink_target(&link).expect_err("41-link chain must fail");
        assert_eq!(error.to_string(), "Too many levels of symbolic links");
        Ok(())
    }

    #[test]
    fn temp_directory_and_file_are_owner_only() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let temp_dir = create_temp_directory(dir.path())?;
        assert_eq!(fs::metadata(&temp_dir)?.permissions().mode() & 0o777, 0o700);
        let temp_path = temp_dir.join("contents.tmp");
        let temp_file = create_temp_file(&temp_path)?;
        assert_eq!(
            fs::metadata(&temp_path)?.permissions().mode() & 0o777,
            0o600
        );
        drop(temp_file);
        Ok(())
    }

    #[test]
    fn non_utf8_symlink_target_writes_through() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        // Raw 0xFF bytes (not valid UTF-8) plus a `..` hop that goes through traversal_prefix.
        let real_dir = dir.path().join(OsStr::from_bytes(b"real\xff-dir"));
        fs::create_dir(&real_dir)?;
        fs::create_dir(dir.path().join(OsStr::from_bytes(b"sub\xff")))?;
        let target = real_dir.join("target.txt");
        fs::write(&target, "old")?;
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(
            OsStr::from_bytes(b"sub\xff/../real\xff-dir/target.txt"),
            &link,
        )?;
        write_file_string_atomically(&link, "new")?;
        assert_eq!(fs::read_to_string(&target)?, "new");
        no_temp_dirs(dir.path());
        Ok(())
    }
}
