//! The `.ycore` folder: what Yile and Yuva keep on each drive (thumbnails, Yile's trash, folder icons), and the
//! hidden `.ycore` folder a folder can keep its own icon in. Shared by Yile and Yuva: keep both copies the same.
//!
//! - Windows: at the root of every drive except the system drive (`H:\.ycore`).
//! - Linux: at the mount point of every real drive except `/` (`/run/media/yama/Data/.ycore`) that is writable or
//!   already has one (read-only drives are still read from).
//!
//! Anywhere else (the system drive, `/` and what isn't a separate drive) the programs use their own data folders.
//! It used to be called `.yuva`; leftover `.yuva` folders are only kept out of file listings.

#![allow(dead_code)]

use std::{
    ffi::OsStr,
    path::{Component, Path, PathBuf},
};

pub const NAME: &str = ".ycore";
const OLD_NAME: &str = ".yuva";

/// `.ycore` (or a leftover `.yuva`): kept out of listings and file counts.
pub fn is_store_name(name: &OsStr) -> bool {
    name.eq_ignore_ascii_case(NAME) || name.eq_ignore_ascii_case(OLD_NAME)
}

/// The drive root (Windows) or mount point (Linux) whose `.ycore` serves `path`, if it has one.
pub fn drive_root(path: &Path) -> Option<PathBuf> {
    imp::drive_root(path)
}

/// The drive (Windows: `H:\`) or mount point (Linux; None on `/`) `path` is on, whether or not it has a `.ycore`.
pub fn mount_point(path: &Path) -> Option<PathBuf> {
    imp::mount_point(path)
}

/// `<drive root>/.ycore` for `path`, if its drive has one.
pub fn dir_for(path: &Path) -> Option<PathBuf> {
    drive_root(path).map(|root| root.join(NAME))
}

/// The path's parts below its drive (Windows: below `H:\`; Linux: below its mount point, or all of them on `/`),
/// lowercased: the stable part of thumbnail keys, so a cache still works after the drive letter or mount point
/// changes.
pub fn key_parts(path: &Path) -> Vec<String> {
    let below = imp::mount_point(path).and_then(|m| path.strip_prefix(m).ok().map(Path::to_path_buf));
    below
        .as_deref()
        .unwrap_or(path)
        .components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_string_lossy().to_lowercase()),
            _ => None,
        })
        .collect()
}

#[cfg(windows)]
mod imp {
    use std::path::{Component, Path, PathBuf, Prefix};

    /// `H:\` for a path on drive H.
    pub fn mount_point(path: &Path) -> Option<PathBuf> {
        let mut it = path.components();
        match (it.next(), it.next()) {
            (Some(Component::Prefix(p)), Some(Component::RootDir)) => match p.kind() {
                Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => Some(PathBuf::from(format!("{}:\\", letter as char))),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn drive_root(path: &Path) -> Option<PathBuf> {
        let root = mount_point(path)?;
        let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        let is_system = root.to_string_lossy().trim_end_matches('\\').eq_ignore_ascii_case(system.trim_end_matches('\\'));
        (!is_system).then_some(root)
    }
}

#[cfg(not(windows))]
mod imp {
    use std::{
        collections::HashMap,
        path::{Path, PathBuf},
        sync::Mutex,
        time::{Duration, Instant},
    };

    struct Mount {
        point: PathBuf,
        fstype: String,
    }

    struct Cache {
        read: Instant,
        mounts: Vec<Mount>,
        writable: HashMap<PathBuf, bool>,
    }

    static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

    /// Filesystems that are real drives (not proc, tmpfs, overlays...).
    const DRIVE_FS: &[&str] = &[
        "ext2", "ext3", "ext4", "btrfs", "xfs", "f2fs", "jfs", "reiserfs", "zfs", "bcachefs", "vfat", "exfat", "ntfs",
        "ntfs3", "fuseblk", "hfsplus", "udf",
    ];

    /// `/proc/self/mountinfo`: mount point (field 5) and type (first field after " - ").
    fn read_mounts() -> Vec<Mount> {
        let text = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        text.lines()
            .filter_map(|line| {
                let (left, right) = line.split_once(" - ")?;
                let point = left.split(' ').nth(4)?;
                let fstype = right.split(' ').next()?;
                Some(Mount { point: PathBuf::from(unescape(point)), fstype: fstype.to_owned() })
            })
            .collect()
    }

    /// mountinfo writes spaces and the like as `\040`.
    fn unescape(s: &str) -> String {
        let b = s.as_bytes();
        let mut out = Vec::with_capacity(b.len());
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
                out.push((b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0'));
                i += 4;
            } else {
                out.push(b[i]);
                i += 1;
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    fn with_cache<R>(f: impl FnOnce(&mut Cache) -> R) -> R {
        let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        let stale = guard.as_ref().is_none_or(|c| c.read.elapsed() > Duration::from_secs(3));
        if stale {
            *guard = Some(Cache { read: Instant::now(), mounts: read_mounts(), writable: HashMap::new() });
        }
        f(guard.as_mut().expect("just filled"))
    }

    /// The mount point `path` is on (the longest one it is under), unless that is `/`.
    fn find(cache: &Cache, path: &Path) -> Option<usize> {
        if !path.is_absolute() {
            return None;
        }
        let (i, m) = cache
            .mounts
            .iter()
            .enumerate()
            .filter(|(_, m)| path.starts_with(&m.point))
            .max_by_key(|(_, m)| m.point.as_os_str().len())?;
        (m.point != Path::new("/")).then_some(i)
    }

    pub fn mount_point(path: &Path) -> Option<PathBuf> {
        with_cache(|cache| find(cache, path).map(|i| cache.mounts[i].point.clone()))
    }

    pub fn drive_root(path: &Path) -> Option<PathBuf> {
        with_cache(|cache| {
            let i = find(cache, path)?;
            let mount = &cache.mounts[i];
            if !DRIVE_FS.contains(&mount.fstype.as_str()) {
                return None;
            }
            let point = mount.point.clone();
            // A drive mounted read-only (NTFS that Windows left hibernated, say) still has its thumbnails read from
            // an existing .ycore; anything written goes to the local folders instead.
            let ok = *cache.writable.entry(point.clone()).or_insert_with(|| writable(&point) || point.join(super::NAME).is_dir());
            ok.then_some(point)
        })
    }

    /// Can we make `.ycore` there? (`/home` on its own partition, for one, belongs to root.)
    fn writable(dir: &Path) -> bool {
        use std::os::unix::ffi::OsStrExt;
        unsafe extern "C" {
            fn access(path: *const std::ffi::c_char, mode: std::ffi::c_int) -> std::ffi::c_int;
        }
        const W_OK: std::ffi::c_int = 2;
        let Ok(c) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else { return false };
        // SAFETY: a valid NUL-terminated path.
        unsafe { access(c.as_ptr(), W_OK) == 0 }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn unescapes_spaces() {
            assert_eq!(super::unescape("/run/media/yama/My\\040Drive"), "/run/media/yama/My Drive");
        }
    }
}
