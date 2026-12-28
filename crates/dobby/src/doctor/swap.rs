//! Whether memory can end up on a disk. A recording is only ever in memory, and must stay there.

use std::{io::ErrorKind, path::Path};

#[derive(Debug, PartialEq, Eq)]
pub enum Swap {
    Off,
    /// Compressed, and never written to a disk.
    InMemory,
    OnDisk,
    /// It could not be read, so it may be on a disk.
    Unknown,
}

pub const FIX: &str = "docs/install.md#swap";

impl Swap {
    /// Why Dobby doesn't record.
    pub const fn problem(&self) -> Option<&'static str> {
        match self {
            Self::Off | Self::InMemory => None,
            Self::OnDisk => Some(
                "this machine moves memory to its disk, where a part of a recording could stay, so Dobby \
                 doesn't record",
            ),
            Self::Unknown => Some(
                "Dobby can't tell whether this machine moves memory to its disk, so it doesn't record",
            ),
        }
    }
}

/// Of this machine.
pub fn here() -> Swap {
    look(Path::new("/proc"), Path::new("/sys"))
}

pub fn look(proc: &Path, sys: &Path) -> Swap {
    let Ok(swaps) = std::fs::read_to_string(proc.join("swaps")) else { return Swap::Unknown };
    let mut found = Swap::Off;
    // The first line is the heading.
    for line in swaps.lines().skip(1).filter(|line| !line.trim().is_empty()) {
        let device = line.split_whitespace().next().unwrap_or_default();
        let device = device.rsplit('/').next().unwrap_or_default();
        let is_zram = device.strip_prefix("zram").is_some_and(|number| {
            !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
        });
        if !is_zram {
            return Swap::OnDisk;
        }
        // Raspberry Pi OS lets zram write idle pages to a file, which only this tells.
        match std::fs::read_to_string(sys.join("block").join(device).join("backing_dev")) {
            Ok(backing) if backing.trim() == "none" => found = Swap::InMemory,
            Ok(_) => return Swap::OnDisk,
            // Without this file, the kernel can't write zram to a disk. Without the device's folder,
            // nothing is known.
            Err(error)
                if error.kind() == ErrorKind::NotFound
                    && sys.join("block").join(device).is_dir() =>
            {
                found = Swap::InMemory;
            }
            Err(_) => return Swap::Unknown,
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADING: &str = "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n";

    fn swap(devices: &[&str], backing: Option<&str>) -> Swap {
        let folder = tempfile::tempdir().unwrap();
        let zram = folder.path().join("block/zram0");
        std::fs::create_dir_all(&zram).unwrap();
        if let Some(backing) = backing {
            std::fs::write(zram.join("backing_dev"), backing).unwrap();
        }
        let lines: String =
            devices.iter().map(|name| format!("{name} partition\t2097148\t0\t100\n")).collect();
        std::fs::write(folder.path().join("swaps"), format!("{HEADING}{lines}")).unwrap();
        look(folder.path(), folder.path())
    }

    #[test]
    fn only_memory_that_never_reaches_a_disk_passes() {
        assert_eq!(swap(&[], None), Swap::Off);
        assert_eq!(swap(&["/dev/zram0"], Some("none\n")), Swap::InMemory);
        assert_eq!(swap(&["/dev/zram0"], None), Swap::InMemory);
        // What Raspberry Pi OS does unless it is told otherwise.
        assert_eq!(swap(&["/dev/zram0"], Some("/dev/loop0\n")), Swap::OnDisk);
        assert_eq!(swap(&["/var/swap"], None), Swap::OnDisk);
        assert_eq!(swap(&["/dev/zram0", "/dev/sda2"], Some("none\n")), Swap::OnDisk);
        assert_eq!(swap(&["/mnt/zram0-copy"], Some("none\n")), Swap::OnDisk);
    }

    #[test]
    fn what_cannot_be_read_does_not_pass() {
        assert_eq!(swap(&["/dev/zram1"], Some("none\n")), Swap::Unknown);
        assert_eq!(look(Path::new("/no/such"), Path::new("/no/such")), Swap::Unknown);
    }
}
