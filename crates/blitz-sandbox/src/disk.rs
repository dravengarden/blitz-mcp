//! How much space the writable directories take.
//!
//! An ordinary user can set no quota, so the keeper measures. It looks at the
//! free space often, which is cheap, and at the files only when enough of it is
//! gone or some time has passed.
use std::{
    collections::HashSet,
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub const POLL: Duration = Duration::from_millis(250);
/// Growth beyond the limit that is still accepted, for a command that cleans up.
const SLACK: u64 = 1 << 20;
/// Files that are deleted but still open are not found by looking at the files.
/// They end here: the file system keeps one part in fifty free.
const RESERVE: u64 = 50;

pub struct Disk {
    directories: Vec<PathBuf>,
    limit: u64,
    used: u64,
    /// More than this is too much. The limit, or what there was after a kill.
    ceiling: u64,
    free: u64,
    measured: Instant,
    took: Duration,
}

impl Disk {
    pub fn new(directories: Vec<PathBuf>, limit: u64) -> io::Result<Self> {
        let mut disk = Self {
            directories,
            limit,
            used: 0,
            ceiling: limit,
            free: 0,
            measured: Instant::now(),
            took: Duration::ZERO,
        };
        disk.free = disk.space()?.0;
        disk.measure();
        disk.ceiling = disk.ceiling.max(disk.used);
        Ok(disk)
    }

    /// Whether the commands have to be stopped now.
    pub fn is_exceeded(&mut self) -> io::Result<bool> {
        let (free, reserve) = self.space()?;
        let lost = self.free.saturating_sub(free);
        let room = self.ceiling.saturating_sub(self.used);
        let idle = self.measured.elapsed();
        // Looking must not cost more than a tenth of the time.
        if (lost > room / 2 || idle > Duration::from_secs(5)) && idle > self.took * 10 {
            self.free = free;
            self.measure();
        }
        if self.used > self.ceiling.saturating_add(SLACK) {
            self.ceiling = self.used;
            return Ok(true);
        }
        // Space that was given back does not come again.
        self.ceiling = self.ceiling.min(self.used).max(self.limit);
        Ok(free < reserve)
    }

    /// The least free space of the file systems, with what is to stay free there.
    fn space(&self) -> io::Result<(u64, u64)> {
        let mut least = (u64::MAX, 0);
        for directory in &self.directories {
            let about = rustix::fs::statvfs(directory)?;
            let free = about.f_bavail.saturating_mul(about.f_frsize);
            if free < least.0 {
                let all = about.f_blocks.saturating_mul(about.f_frsize);
                least = (free, all / RESERVE);
            }
        }
        Ok(least)
    }

    fn measure(&mut self) {
        let started = Instant::now();
        let mut linked = HashSet::new();
        self.used = self.directories.iter().map(|d| size(d, &mut linked)).sum();
        self.took = started.elapsed();
        self.measured = Instant::now();
    }
}

/// Files come and go meanwhile, so errors are passed over.
fn size(directory: &Path, linked: &mut HashSet<(u64, u64)>) -> u64 {
    let mut total = 0;
    let mut open = vec![directory.to_path_buf()];
    while let Some(directory) = open.pop() {
        for entry in fs::read_dir(directory).into_iter().flatten().flatten() {
            // Does not follow links.
            let Ok(about) = entry.metadata() else {
                continue;
            };
            if about.is_dir() {
                open.push(entry.path());
            } else if about.nlink() > 1 && !linked.insert((about.dev(), about.ino())) {
                continue;
            }
            total += about.blocks() * 512;
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleaning_up_is_allowed_and_growing_is_not() {
        let place = tempfile::tempdir().expect("directory");
        let write = |name: &str, megabytes: usize| {
            fs::write(place.path().join(name), vec![1; megabytes << 20]).expect("file");
        };
        let mut disk = Disk::new(vec![place.path().into()], 8 << 20).expect("disk");
        let mut exceeded = || {
            disk.measure();
            disk.is_exceeded().expect("space")
        };
        write("a", 4);
        fs::hard_link(place.path().join("a"), place.path().join("b")).expect("link");
        std::os::unix::fs::symlink("/", place.path().join("root")).expect("link");
        assert!(!exceeded());
        write("c", 12);
        assert!(exceeded());
        // Once is enough: the next command may remove files.
        assert!(!exceeded());
        write("d", 4);
        assert!(exceeded());
        fs::remove_file(place.path().join("c")).expect("removed");
        assert!(!exceeded());
        write("c", 12);
        assert!(exceeded());
    }
}
