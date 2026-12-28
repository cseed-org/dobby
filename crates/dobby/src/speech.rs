//! The speech model's files. Dobby gets them only when someone asks for them in `setup`, checks each one,
//! and uses them only when all are there.

use aws_lc_rs::digest::{Context, SHA256};
use bzip2::read::MultiBzDecoder;
use dobby_app::http::Downloads;
use dobby_core::{Error, ErrorKind, Result, transcription::MODEL_FILES};
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, BufReader, Read, Write},
    path::{Path, PathBuf},
};

const CONTEXT: &str = "getting the speech model";
/// In the data folder. In it, each model has a folder of its own.
const FOLDER: &str = "speech";
/// Held by the one `setup` that changes something here.
const LOCK: &str = "speech.lock";
/// Dobby's own data needs space too.
const SPARE: u64 = 500_000_000;
const MEGABYTE: u64 = 1_000_000;

const PARAKEET: &str = "parakeet-v2";
const RELEASES: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models";
const ARCHIVE: &str = "sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8.tar.bz2";
const DETECTOR: &str = "silero_vad.onnx";

/// Tells the person how far it is.
pub type Say<'a> = dyn FnMut(&str) -> Result<()> + Send + 'a;

struct Part {
    /// The file's name, here and in the archive.
    name: &'static str,
    bytes: u64,
    /// SHA-256, in hexadecimal.
    sum: String,
}

impl Part {
    fn new(name: &'static str, bytes: u64, sum: &str) -> Self {
        Self { name, bytes, sum: sum.to_owned() }
    }
}

/// A model at a fixed place, with the checksum of everything.
pub struct Model {
    /// Of its folder. Another model or version needs another name.
    name: &'static str,
    /// The address of the folder with the two downloads.
    address: String,
    archive: Part,
    /// Tells speech from silence. A download of its own.
    detector: Part,
    /// What Dobby takes from the archive.
    unpacked: Vec<Part>,
}

impl Model {
    /// The same files as in `scripts/speech.sh`, with which the tests run. A test compares them.
    pub fn parakeet() -> Self {
        let part = Part::new;
        Self {
            name: PARAKEET,
            address: RELEASES.to_owned(),
            archive: part(
                ARCHIVE,
                482_423_982,
                "32138e576b4f074155bb3c51f3a7c242c741948b5fce2c6e670cfbf43ccd4775",
            ),
            detector: part(
                DETECTOR,
                643_854,
                "9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6",
            ),
            unpacked: vec![
                part(
                    "encoder.int8.onnx",
                    42_502_569,
                    "742e2e690c0e3c4196a7563c78152828e6c11a8c91f8c9152844ea8541355837",
                ),
                part(
                    "encoder.int8.weights",
                    609_820_416,
                    "b6678f0e972a038eb45f0f891c3a6be4a810131570e1d4b4702112a7b5aacfbb",
                ),
                part(
                    "decoder.int8.onnx",
                    7_257_753,
                    "4d097bae3bac5c96018d5293ba39f1b657296102b142affda40378f38b020f41",
                ),
                part(
                    "joiner.int8.onnx",
                    1_739_080,
                    "77a29f3e5ac7d37074e0af465391b80f314015d5b97f0f90c6c7767f1d56f428",
                ),
                part(
                    "tokens.txt",
                    9_384,
                    "ec182b70dd42113aff6c5372c75cac58c952443eb22322f57bbd7f53977d497d",
                ),
            ],
        }
    }

    /// Gets what is missing or damaged. After a break it goes on where it was, and until everything is there
    /// and right, an earlier model stays. `free` says how many bytes a folder's disk has left.
    pub async fn install(
        &self,
        data_dir: &Path,
        free: impl Fn(&Path) -> Option<u64>,
        say: &mut Say<'_>,
    ) -> Result<()> {
        let _lock = lock(data_dir)?;
        let home = data_dir.join(FOLDER);
        fs::create_dir_all(&home).map_err(disk)?;
        let target = home.join(self.name);
        if self.look(data_dir, true) != Found::Right {
            let new = home.join(format!("{}.new", self.name));
            delete(&new)?;
            let archive = home.join(format!("{}.part", self.name));
            self.check_space(&archive, free(&home), say)?;
            self.fetch(&self.archive, &archive, say).await?;
            say("Checking and unpacking it. This takes a few minutes…")?;
            fs::create_dir(&new).map_err(disk)?;
            self.unpack(&archive, &new)?;
            let detector = new.join(self.detector.name);
            self.fetch(&self.detector, &detector, say).await?;
            close(&detector)?;
            sync(&new)?;
            delete(&target)?;
            fs::rename(&new, &target).map_err(disk)?;
            sync(&home)?;
        }
        // An earlier model, and what a broken installation left.
        for path in inside(&home).filter(|path| *path != target) {
            delete(&path)?;
        }
        Ok(())
    }

    /// It always compares the sizes, and the checksums only with `sums`: for that it reads all
    /// of the model.
    pub fn look(&self, data_dir: &Path, sums: bool) -> Found {
        let (home, place) = (data_dir.join(FOLDER), folder(data_dir));
        if !is_complete(&place) {
            let has_some = inside(&home).next().is_some();
            return if has_some { Found::Unfinished } else { Found::Nothing };
        }
        if place != home.join(self.name) {
            return Found::Earlier;
        }
        let is_right = |part: &Part| {
            let path = place.join(part.name);
            if !sums {
                return fs::metadata(path).is_ok_and(|file| file.len() == part.bytes);
            }
            let sum = File::open(path)
                .map_err(disk)
                .and_then(|file| copy(file, &mut io::sink(), part.bytes));
            sum.is_ok_and(|sum| sum.as_deref() == Some(&*part.sum))
        };
        let mut parts = self.unpacked.iter().chain([&self.detector]);
        parts.find(|part| !is_right(part)).map_or(Found::Right, |part| Found::Damaged(part.name))
    }

    fn check_space(&self, archive: &Path, free: Option<u64>, say: &mut Say<'_>) -> Result<()> {
        let there = fs::metadata(archive).map_or(0, |file| file.len());
        let unpacked: u64 = self.unpacked.iter().map(|part| part.bytes).sum();
        let missing = self.archive.bytes.saturating_sub(there) + unpacked + self.detector.bytes;
        let needed = missing + SPARE;
        let Some(free) = free.filter(|free| *free < needed) else { return Ok(()) };
        say(&format!(
            "This needs {} MB of free disk space, and there are {} MB.",
            needed / MEGABYTE,
            free / MEGABYTE
        ))?;
        Err(Error::new(ErrorKind::NotConfigured, CONTEXT)
            .told("There is too little disk space for the speech model. Free some, and try again."))
    }

    /// Downloads the file, or the rest of it, and checks it.
    async fn fetch(&self, part: &Part, path: &Path, say: &mut Say<'_>) -> Result<()> {
        let url = format!("{}/{}", self.address, part.name);
        let client = Downloads::new()?;
        let mut file = File::options().create(true).append(true).open(path).map_err(disk)?;
        let mut there = file.metadata().map_err(disk)?.len();
        while there < part.bytes {
            let before = there;
            let ended = pour(&client, &url, part, &mut file, &mut there, say).await;
            let is_broken_off = ended.as_ref().is_err_and(|error| {
                matches!(error.kind(), ErrorKind::Unavailable | ErrorKind::Timeout)
            });
            // As long as something comes, it goes on by itself.
            if there > before && is_broken_off {
                say("The connection broke off. Going on…")?;
                continue;
            }
            ended?;
            if there <= before {
                return Err(broken_off(Error::new(ErrorKind::Unavailable, CONTEXT)));
            }
        }
        let sum = copy(File::open(path).map_err(disk)?, &mut io::sink(), part.bytes)?;
        if sum.as_deref() != Some(&*part.sum) {
            fs::remove_file(path).map_err(disk)?;
            return Err(wrong());
        }
        Ok(())
    }

    fn unpack(&self, archive: &Path, new: &Path) -> Result<()> {
        let file = BufReader::new(File::open(archive).map_err(disk)?);
        let mut archive = tar::Archive::new(MultiBzDecoder::new(file));
        let mut left: Vec<_> = self.unpacked.iter().collect();
        for entry in archive.entries().map_err(unreadable)? {
            let entry = entry.map_err(unreadable)?;
            // Only the names that Dobby knows, so the archive decides nothing about where files go.
            let path = entry.path().map_err(unreadable)?.into_owned();
            let is_it = |part: &&Part| path.file_name() == Some(OsStr::new(part.name));
            let Some(at) = left.iter().position(is_it) else { continue };
            if !entry.header().entry_type().is_file() {
                return Err(wrong());
            }
            let part = left.swap_remove(at);
            let path = new.join(part.name);
            let mut file = File::create_new(&path).map_err(disk)?;
            if copy(entry, &mut file, part.bytes)?.as_deref() != Some(&*part.sum) {
                return Err(wrong());
            }
            close(&path)?;
        }
        if left.is_empty() { Ok(()) } else { Err(wrong()) }
    }
}

/// What there is of a model.
#[derive(Debug, PartialEq, Eq)]
pub enum Found {
    Nothing,
    /// The start of a download, or only some of the files.
    Unfinished,
    /// Whole, but not the one for this version of Dobby.
    Earlier,
    Damaged(&'static str),
    Right,
}

/// Where the model is, or will be.
pub fn folder(data_dir: &Path) -> PathBuf {
    let home = data_dir.join(FOLDER);
    let current = home.join(PARAKEET);
    if is_complete(&current) {
        return current;
    }
    // After an update of Dobby, the earlier one works on until `setup` got the new one.
    inside(&home).find(|path| is_complete(path)).unwrap_or(current)
}

/// Whether Dobby has a model to work with.
pub fn is_installed(data_dir: &Path) -> bool {
    is_complete(&folder(data_dir))
}

/// Deletes the model, and what is left of a broken installation. False if there was nothing.
pub fn remove(data_dir: &Path) -> Result<bool> {
    let home = data_dir.join(FOLDER);
    if !home.exists() {
        return Ok(false);
    }
    let _lock = lock(data_dir)?;
    delete(&home)?;
    Ok(true)
}

fn is_complete(folder: &Path) -> bool {
    folder.extension().is_none() && MODEL_FILES.iter().all(|file| folder.join(file).is_file())
}

fn inside(folder: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path())
}

fn lock(data_dir: &Path) -> Result<File> {
    let file = File::options().create(true).append(true).open(data_dir.join(LOCK));
    let file = file.map_err(disk)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => Err(Error::new(ErrorKind::Conflict, CONTEXT)
            .told("Another setup is working on the speech model. Wait until it is done.")),
        Err(fs::TryLockError::Error(error)) => Err(disk(error)),
    }
}

/// Appends what comes, and counts it in `there`.
async fn pour(
    client: &Downloads,
    url: &str,
    part: &Part,
    file: &mut File,
    there: &mut u64,
    say: &mut Say<'_>,
) -> Result<()> {
    let mut download = client.open(CONTEXT, url, *there).await.map_err(broken_off)?;
    if download.starts_at != *there {
        // It sends all of it again.
        file.set_len(0).map_err(disk)?;
        *there = 0;
        if download.starts_at != 0 {
            return Err(wrong());
        }
    }
    let tenth = |there: u64| there * 10 / part.bytes;
    while let Some(chunk) = download.chunk().await.map_err(broken_off)? {
        let chunk = chunk.as_ref();
        let before = *there;
        if before + chunk.len() as u64 > part.bytes {
            file.set_len(0).map_err(disk)?;
            *there = 0;
            return Err(wrong());
        }
        file.write_all(chunk).map_err(disk)?;
        *there += chunk.len() as u64;
        if part.bytes > 10 * MEGABYTE && tenth(*there) > tenth(before) {
            say(&format!("  {} of {} MB", *there / MEGABYTE, part.bytes / MEGABYTE))?;
        }
    }
    file.sync_all().map_err(disk)
}

/// Copies and returns the SHA-256, or `None` when it isn't exactly this long.
fn copy(mut from: impl Read, to: &mut impl Write, bytes: u64) -> Result<Option<String>> {
    let (mut sum, mut copied) = (Context::new(&SHA256), 0);
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let length = from.read(&mut buffer).map_err(unreadable)?;
        if length == 0 {
            break;
        }
        copied += length as u64;
        if copied > bytes {
            return Ok(None);
        }
        sum.update(&buffer[..length]);
        to.write_all(&buffer[..length]).map_err(disk)?;
    }
    let sum = sum.finish().as_ref().iter().map(|byte| format!("{byte:02x}")).collect();
    Ok((copied == bytes).then_some(sum))
}

/// A finished file: whole on the disk, and nobody writes to it any more.
fn close(path: &Path) -> Result<()> {
    let file = File::options().append(true).open(path).map_err(disk)?;
    file.sync_all().map_err(disk)?;
    let mut permissions = file.metadata().map_err(disk)?.permissions();
    #[cfg(unix)]
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o444);
    #[cfg(not(unix))]
    permissions.set_readonly(true);
    fs::set_permissions(path, permissions).map_err(disk)
}

/// So that a power cut can't take back what was renamed in this folder.
#[cfg(unix)]
fn sync(folder: &Path) -> Result<()> {
    File::open(folder).and_then(|folder| folder.sync_all()).map_err(disk)
}

#[cfg(not(unix))]
fn sync(_: &Path) -> Result<()> {
    Ok(())
}

fn delete(path: &Path) -> Result<()> {
    let done = if path.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) };
    match done {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(disk(error)),
        _ => Ok(()),
    }
}

fn disk(error: io::Error) -> Error {
    let told = if error.kind() == io::ErrorKind::StorageFull {
        "The disk is full. Free some space, and run ./dobby setup speech: it goes on where it stopped."
    } else {
        "Dobby can't change the speech model in its data folder. Check who owns that folder."
    };
    Error::new(ErrorKind::Internal, CONTEXT).told(told).caused_by(error)
}

fn broken_off(error: Error) -> Error {
    error.told(
        "The speech model can't be downloaded now. Run ./dobby setup speech later: it goes on where it \
         stopped.",
    )
}

fn unreadable(error: io::Error) -> Error {
    wrong().caused_by(error)
}

fn wrong() -> Error {
    Error::new(ErrorKind::InvalidInput, CONTEXT).told(
        "What came isn't the speech model that Dobby knows, so Dobby doesn't use it. Run ./dobby setup \
         speech again. If that doesn't help, tell a maintainer.",
    )
}

#[cfg(test)]
pub mod tests;
