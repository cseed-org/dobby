//! Keeps what was said inside this process, before any of it arrives.

use rustix::{
    io,
    mm::{MlockAllFlags, mlockall},
    process::{
        DumpableBehavior, Resource, Rlimit, Signal, getrlimit, nice, set_dumpable_behavior,
        setrlimit,
    },
};
use std::{
    fs::File,
    io::{stdin, stdout},
    os::fd::AsFd,
};

/// Beyond this the system gives the process no more memory. It ends itself before: see [`crate::memory`].
pub const MOST_MEMORY: u64 = 3 * 1024 * 1024 * 1024;
/// The lowest priority: Dobby itself goes first. For everything else on the computer, `cpu_shares` in
/// `compose.yaml` does the same.
const NICENESS: i32 = 19;

/// The two pipes to Dobby. Nothing else in this process can write to them.
pub struct Pipes {
    pub input: File,
    pub output: File,
}

/// Takes the pipes away from the libraries, which could print what was said.
pub fn pipes() -> std::io::Result<Pipes> {
    let input = File::from(stdin().as_fd().try_clone_to_owned()?);
    let output = File::from(stdout().as_fd().try_clone_to_owned()?);
    let nowhere = File::options().read(true).write(true).open("/dev/null")?;
    rustix::stdio::dup2_stdin(&nowhere)?;
    rustix::stdio::dup2_stdout(&nowhere)?;
    rustix::stdio::dup2_stderr(&nowhere)?;
    Ok(Pipes { input, output })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Memory {
    /// None of it may ever reach a disk. If the system refuses, nothing starts.
    Locked,
    /// For tests, on a computer that doesn't allow it.
    LockedIfAllowed,
}

/// If this fails, the process must not take any audio.
pub fn seal(memory: Memory) -> io::Result<()> {
    // Dobby itself is worth more when memory runs out. Has to come before the next lines, which close
    // this file for the process.
    let _ = std::fs::write("/proc/self/oom_score_adj", "1000");
    // No dump of the memory after a crash, also not through a program that collects them, and no other
    // process of this user can read it.
    setrlimit(Resource::Core, Rlimit { current: Some(0), maximum: Some(0) })?;
    set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    let _ = nice(NICENESS);

    let may_lock = getrlimit(Resource::Memlock).maximum;
    if may_lock.is_some_and(|most| most < MOST_MEMORY) {
        return if memory == Memory::Locked { Err(io::Errno::PERM) } else { Ok(()) };
    }
    setrlimit(Resource::Memlock, Rlimit { current: may_lock, maximum: may_lock })?;
    let most = Some(MOST_MEMORY);
    let allowed = getrlimit(Resource::Data).maximum;
    let most = allowed.map_or(most, |allowed| Some(allowed.min(MOST_MEMORY)));
    setrlimit(Resource::Data, Rlimit { current: most, maximum: most })?;
    // All of it, now and later, because the libraries copy the audio too. A page counts from its first
    // use, so what is only reserved takes no memory.
    mlockall(MlockAllFlags::CURRENT | MlockAllFlags::FUTURE | MlockAllFlags::ONFAULT)
}

/// Ends the process at once, whatever its other threads do. The system clears its memory.
pub fn leave() -> ! {
    let _ = rustix::process::kill_process(rustix::process::getpid(), Signal::KILL);
    std::process::abort()
}
