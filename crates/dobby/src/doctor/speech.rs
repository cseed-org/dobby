//! Whether this machine can record a meeting in person. Nobody has to: without a speech model, that is all it
//! says. What it tries has nothing to do with any meeting.

use super::{
    Finding, broken,
    swap::{self, Swap},
    warning,
};
use crate::{
    config::Config,
    speech::{Found, Model},
    wiring,
};
use dobby_core::{
    Error, ErrorKind, Result,
    ports::transcriber::Transcriber,
    transcription::{MOST_MEMORY, Passage, SAMPLE_RATE},
};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

const MEGABYTE: u64 = 1_000_000;
/// The model takes 1.3 GB, and the process ends itself when less than 0.27 GB are left. With some room, so that
/// a test never takes the memory of a recording that runs at the same time.
const NEEDED: u64 = 1800 * MEGABYTE;
const GUIDE: &str = "docs/install.md#record-meetings-in-person";

/// What the system says about its memory, in bytes.
struct Machine {
    swap: Swap,
    /// How much a process may keep off the disk. `None` is all of it.
    may_lock: Option<u64>,
    /// `None` when the system doesn't tell.
    free: Option<u64>,
    /// How much Dobby's container may use. `None` when nothing holds it back.
    limit: Option<u64>,
}

impl Machine {
    fn look() -> Self {
        let (proc, sys) = (Path::new("/proc"), Path::new("/sys"));
        Self {
            swap: swap::look(proc, sys),
            may_lock: may_lock(),
            free: free(proc),
            limit: limit(&sys.join("fs/cgroup")),
        }
    }
}

/// `is_asked`: someone wants to know just this, so it may take longer.
pub async fn look(config: &Config, is_asked: bool) -> Vec<Finding> {
    match wiring::transcriber::process(config) {
        Ok(process) => {
            let machine = Machine::look();
            let model = Model::parakeet();
            let mut findings =
                examine(&config.data_dir, &model, &machine, &process, is_asked).await;
            // Only a process that started can tell.
            findings.extend(process.has_landlock().map(files));
            findings
        }
        Err(error) => vec![Finding::Broken(error.user_text().into())],
    }
}

async fn examine(
    data_dir: &Path,
    model: &Model,
    machine: &Machine,
    transcriber: &dyn Transcriber,
    is_asked: bool,
) -> Vec<Finding> {
    let state = match model.look(data_dir, is_asked) {
        Found::Nothing => {
            return vec![Finding::Unused("no speech model, so nobody can record in person")];
        }
        Found::Unfinished => {
            return vec![warning(
                "the speech model isn't complete, so nobody can record in person",
                "./dobby setup speech, which goes on where it stopped",
            )];
        }
        Found::Damaged(file) => broken(
            &format!("the speech model's file {file} is damaged"),
            "run ./dobby setup speech twice: first to remove the model, then to get it again",
        ),
        Found::Earlier => warning(
            "the speech model is an earlier one. It works, but this Dobby was made for another",
            "./dobby setup speech",
        ),
        Found::Right if is_asked => {
            Finding::Good("the model is complete, and each file right".into())
        }
        Found::Right => Finding::Good(
            "the model is complete. ./dobby doctor speech also reads each file".into(),
        ),
    };
    let mut findings =
        vec![state, lock(machine.may_lock), memory(machine.free), container(machine.limit)];
    // Without these it could not work, or would take the memory of something else.
    let is_ready = machine.free.is_some_and(|free| free >= NEEDED)
        && !findings.iter().any(|finding| matches!(finding, Finding::Broken(_)));
    // For the test this doesn't matter: nobody said anything in it.
    if let Some(problem) = machine.swap.problem() {
        findings.push(broken(problem, swap::FIX));
    }
    if is_ready {
        findings.push(match hear(transcriber).await {
            Ok(loading) => Finding::Good(format!(
                "started within {} seconds, heard a made-up sound and ended",
                loading.as_secs() + 1
            )),
            Err(error) => broken(
                &format!(
                    "a test with a made-up sound failed: {}",
                    error.user_text().trim_end_matches('.')
                ),
                "./dobby doctor speech, which also reads each file of the model. If they are right, tell a \
                 maintainer",
            ),
        });
    }
    findings
}

/// The time it took to load the model.
async fn hear(transcriber: &dyn Transcriber) -> Result<Duration> {
    let started = Instant::now();
    let mut session = transcriber.start().await?;
    let loading = started.elapsed();
    let hum: Vec<i16> =
        (0..SAMPLE_RATE).map(|at| if (at / 20).is_multiple_of(2) { 3000 } else { -3000 }).collect();
    session.push(&hum).await?;
    // Whatever it takes the sound for, nobody sees it.
    let passages = session.finish().await?;
    if passages.iter().any(|passage| matches!(passage, Passage::Gap { .. })) {
        return Err(Error::new(ErrorKind::Unavailable, "trying speech to text"));
    }
    Ok(loading)
}

fn lock(may_lock: Option<u64>) -> Finding {
    if may_lock.is_some_and(|most| most < MOST_MEMORY) {
        return broken(
            "Dobby may not keep enough memory off the disk, so it doesn't record",
            "./dobby restart",
        );
    }
    Finding::Good("a recording can be kept off the disk".into())
}

fn memory(free: Option<u64>) -> Finding {
    match free {
        Some(free) if free >= NEEDED => {
            Finding::Good(format!("{} MB of memory are free", free / MEGABYTE))
        }
        Some(free) => warning(
            &format!(
                "only {} MB of memory are free, and a recording needs {}, so nothing was tried. While a \
                 meeting is being recorded, this is normal",
                free / MEGABYTE,
                NEEDED / MEGABYTE
            ),
            "stop something else on this machine",
        ),
        None => warning("Dobby can't tell how much memory is free, so nothing was tried", GUIDE),
    }
}

fn container(limit: Option<u64>) -> Finding {
    match limit {
        Some(limit) if limit >= NEEDED => {
            Finding::Good("this system limits the memory of Dobby's container".into())
        }
        Some(limit) => broken(
            &format!(
                "Dobby's container gets only {} MB of memory, and a recording needs {}",
                limit / MEGABYTE,
                NEEDED / MEGABYTE
            ),
            "./dobby restart. If .env in Dobby's folder has a line DOBBY_MEMORY=, remove it first",
        ),
        None => Finding::Warning(format!(
            "this system doesn't limit the memory of Dobby's container, so only the speech program itself \
             makes sure that a recording leaves enough for everything else. Nothing has to be done: {GUIDE}"
        )),
    }
}

fn files(has_landlock: bool) -> Finding {
    if has_landlock {
        return Finding::Good("while it loads, the speech program can read only its model".into());
    }
    Finding::Warning(
        "this system has no Landlock, which would keep the speech program to its model while it loads. It \
         still has no network and changes no file, and before it gets any sound it can't open files. Nothing \
         has to be done"
            .into(),
    )
}

#[cfg(unix)]
fn may_lock() -> Option<u64> {
    rustix::process::getrlimit(rustix::process::Resource::Memlock).maximum
}

#[cfg(not(unix))]
fn may_lock() -> Option<u64> {
    Some(0)
}

fn free(proc: &Path) -> Option<u64> {
    let text = fs::read_to_string(proc.join("meminfo")).ok()?;
    let value = text.lines().find_map(|line| line.strip_prefix("MemAvailable:"))?;
    let kilobytes: u64 = value.trim().strip_suffix("kB")?.trim().parse().ok()?;
    Some(kilobytes * 1024)
}

/// A kernel that ignores the limit doesn't have the file. Without a limit there is no number in it, or in the
/// first version of control groups one that no computer has.
fn limit(groups: &Path) -> Option<u64> {
    ["memory.max", "memory/memory.limit_in_bytes"]
        .iter()
        .find_map(|file| fs::read_to_string(groups.join(file)).ok())
        .and_then(|text| text.trim().parse().ok())
        .filter(|limit| *limit < 1 << 60)
}

#[cfg(test)]
mod tests;
