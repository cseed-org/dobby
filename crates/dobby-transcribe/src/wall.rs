//! Takes away from this process what it doesn't need. It gets only sound, but a fault in the speech libraries
//! could let a sound or a model turn it against Dobby, as whose user it runs, in the same container.
//!
//! There are two steps. While the model is loaded, the libraries do a lot, so a list says what is refused.
//! Before the first sound comes a short list of what is still allowed. What is refused fails with an error, as
//! it does without permission.

use landlock::{
    ABI, Access, AccessFs, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetError, RulesetStatus,
    path_beneath_rules,
};
use libc::c_long;
use rustix::process::getpid;
use seccompiler::{
    BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
    SeccompRule, apply_filter, apply_filter_all_threads,
};
use std::collections::BTreeMap;

/// The model, and beside it what libraries look at to know the computer. The process reads its own memory use
/// in `/proc`.
const READABLE: [&str; 5] = ["/proc", "/sys", "/usr", "/lib", "/dev/urandom"];

/// The network, other programs and other processes, and every change to a file that isn't open for writing.
const NEVER: &[c_long] = &[
    libc::SYS_socket,
    libc::SYS_socketpair,
    // It could do most of this list by itself.
    libc::SYS_io_uring_setup,
    libc::SYS_io_uring_enter,
    libc::SYS_io_uring_register,
    libc::SYS_execve,
    libc::SYS_execveat,
    libc::SYS_ptrace,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    libc::SYS_process_madvise,
    libc::SYS_pidfd_open,
    libc::SYS_pidfd_getfd,
    libc::SYS_pidfd_send_signal,
    libc::SYS_tkill,
    libc::SYS_setpriority,
    libc::SYS_ioprio_set,
    libc::SYS_unshare,
    libc::SYS_setns,
    libc::SYS_mount,
    libc::SYS_open_tree,
    libc::SYS_move_mount,
    libc::SYS_bpf,
    libc::SYS_perf_event_open,
    libc::SYS_userfaultfd,
    libc::SYS_keyctl,
    libc::SYS_add_key,
    libc::SYS_request_key,
    // Their flags are out of sight, or the file has no name. Nothing here uses them.
    libc::SYS_openat2,
    libc::SYS_open_by_handle_at,
    libc::SYS_unlinkat,
    libc::SYS_renameat,
    libc::SYS_renameat2,
    libc::SYS_mkdirat,
    libc::SYS_linkat,
    libc::SYS_symlinkat,
    libc::SYS_mknodat,
    libc::SYS_truncate,
    // Those with an open file work also when it is open only for reading.
    libc::SYS_fchmod,
    libc::SYS_fchmodat,
    libc::SYS_fchmodat2,
    libc::SYS_fchown,
    libc::SYS_fchownat,
    libc::SYS_utimensat,
    libc::SYS_setxattr,
    libc::SYS_lsetxattr,
    libc::SYS_fsetxattr,
    libc::SYS_removexattr,
    libc::SYS_lremovexattr,
    libc::SYS_fremovexattr,
    // The crate has no names for these yet: setxattrat, removexattrat and file_setattr.
    463,
    466,
    469,
];
/// Older names of some. Compared with Linux' own tables (`scripts/syscall.tbl` and `syscall_64.tbl`): arm64 has
/// none of these.
#[cfg(target_arch = "x86_64")]
const NEVER_OLD: &[c_long] = &[
    libc::SYS_fork,
    libc::SYS_vfork,
    libc::SYS_creat,
    libc::SYS_unlink,
    libc::SYS_rename,
    libc::SYS_mkdir,
    libc::SYS_rmdir,
    libc::SYS_link,
    libc::SYS_symlink,
    libc::SYS_mknod,
    libc::SYS_chmod,
    libc::SYS_chown,
    libc::SYS_lchown,
    libc::SYS_utime,
    libc::SYS_utimes,
    libc::SYS_futimesat,
];
#[cfg(not(target_arch = "x86_64"))]
const NEVER_OLD: &[c_long] = &[];

/// Signals. The process ends itself with one, so it may send them to itself.
const SIGNALS: &[c_long] =
    &[libc::SYS_kill, libc::SYS_tgkill, libc::SYS_rt_sigqueueinfo, libc::SYS_rt_tgsigqueueinfo];

/// Change something about the process whose number they get. 0 is the one that asks.
const ABOUT_A_PROCESS: &[c_long] = &[
    libc::SYS_prlimit64,
    libc::SYS_sched_setaffinity,
    libc::SYS_sched_setattr,
    libc::SYS_sched_setparam,
    libc::SYS_sched_setscheduler,
];

/// Let the kernel send a signal to another process when something happens to a file.
/// The crate has no names for the last two, F_SETSIG and F_SETOWN_EX.
const SIGNALS_FOR_FILES: [i32; 3] = [libc::F_SETOWN, 10, 15];

/// Opens a file, with what for in this argument.
#[cfg(target_arch = "x86_64")]
const OPENING: &[(c_long, u8)] = &[(libc::SYS_openat, 2), (libc::SYS_open, 1)];
#[cfg(not(target_arch = "x86_64"))]
const OPENING: &[(c_long, u8)] = &[(libc::SYS_openat, 2)];

/// All that is left before the first sound, beside a signal to itself: the pipes and the two files that are
/// open, memory, the threads that are there, time, and the end. `tests/speech.rs` looks whether the real
/// model asks for more. None of it opens anything, starts anything or reaches another process.
const ALLOWED: &[c_long] = &[
    libc::SYS_read,
    libc::SYS_write,
    libc::SYS_lseek,
    libc::SYS_close,
    libc::SYS_ppoll,
    libc::SYS_brk,
    libc::SYS_mmap,
    libc::SYS_mremap,
    libc::SYS_mprotect,
    libc::SYS_madvise,
    libc::SYS_munmap,
    libc::SYS_futex,
    libc::SYS_set_robust_list,
    libc::SYS_rseq,
    libc::SYS_sched_yield,
    libc::SYS_sched_getaffinity,
    libc::SYS_sigaltstack,
    libc::SYS_rt_sigaction,
    libc::SYS_rt_sigprocmask,
    libc::SYS_rt_sigreturn,
    libc::SYS_restart_syscall,
    libc::SYS_getpid,
    libc::SYS_gettid,
    libc::SYS_clock_gettime,
    libc::SYS_clock_nanosleep,
    libc::SYS_getrandom,
    libc::SYS_exit,
    libc::SYS_exit_group,
];

/// Without a rule always, and with several if one of them holds.
type Calls = BTreeMap<c_long, Vec<SeccompRule>>;

/// Before the libraries are used, and before there is another thread: later ones inherit it. From now on,
/// files are only read, and where the kernel has Landlock, only those of the model. Returns whether it has.
pub fn close_off(model: &str) -> Option<bool> {
    // Without it, reading files ends with `close`.
    let has_landlock = keep_to(model).unwrap_or(false);
    apply_filter(&without_clone3()?).ok()?;
    apply_filter(&while_loading(own_id())?).ok()?;
    Some(has_landlock)
}

/// Once the model is loaded and every thread is there, and before there is any sound. For all threads.
pub fn close() -> Option<()> {
    apply_filter_all_threads(&while_listening(own_id())?).ok()
}

fn own_id() -> u32 {
    getpid().as_raw_nonzero().get().unsigned_abs()
}

fn while_loading(own: u32) -> Option<BpfProgram> {
    let mut refused: Calls =
        NEVER.iter().chain(NEVER_OLD).map(|call| (*call, Vec::new())).collect();
    for call in SIGNALS {
        refused.insert(*call, vec![when(&[(0, SeccompCmpOp::Ne, own)])?]);
    }
    for call in ABOUT_A_PROCESS {
        let is_other = when(&[(0, SeccompCmpOp::Ne, 0), (0, SeccompCmpOp::Ne, own)])?;
        refused.insert(*call, vec![is_other]);
    }
    // Threads, but no other process: the second step would not hold for that.
    let thread = libc::CLONE_THREAD.unsigned_abs();
    let is_process = when(&[(0, SeccompCmpOp::MaskedEq(thread.into()), 0)])?;
    refused.insert(libc::SYS_clone, vec![is_process]);
    let signals = SIGNALS_FOR_FILES
        .iter()
        .map(|command| when(&[(1, SeccompCmpOp::Eq, command.unsigned_abs())]))
        .collect::<Option<_>>()?;
    refused.insert(libc::SYS_fcntl, signals);
    for (call, flags) in OPENING {
        let has = |mask: i32, value: i32| {
            let is = SeccompCmpOp::MaskedEq(mask.unsigned_abs().into());
            when(&[(*flags, is, value.unsigned_abs())])
        };
        let to_write = vec![
            has(libc::O_ACCMODE, libc::O_WRONLY)?,
            has(libc::O_ACCMODE, libc::O_RDWR)?,
            has(libc::O_CREAT, libc::O_CREAT)?,
            has(libc::O_TRUNC, libc::O_TRUNC)?,
        ];
        refused.insert(*call, to_write);
    }
    program(refused, SeccompAction::Allow, refusal())
}

/// The newer way to start threads and processes keeps what it is asked for out of sight. Told that the kernel
/// doesn't have it, the C library takes `clone`.
fn without_clone3() -> Option<BpfProgram> {
    let missing = SeccompAction::Errno(libc::ENOSYS.unsigned_abs());
    program(Calls::from([(libc::SYS_clone3, Vec::new())]), SeccompAction::Allow, missing)
}

fn while_listening(own: u32) -> Option<BpfProgram> {
    let mut allowed: Calls = ALLOWED.iter().map(|call| (*call, Vec::new())).collect();
    for call in [libc::SYS_kill, libc::SYS_tgkill] {
        allowed.insert(call, vec![when(&[(0, SeccompCmpOp::Eq, own)])?]);
    }
    // Whether a file is open. A build for tests asks before it closes one.
    let is_open = when(&[(1, SeccompCmpOp::Eq, libc::F_GETFD.unsigned_abs())])?;
    allowed.insert(libc::SYS_fcntl, vec![is_open]);
    program(allowed, refusal(), SeccompAction::Allow)
}

/// Whether the kernel does any of it. The oldest version that has it can already limit what is read.
fn keep_to(model: &str) -> Result<bool, RulesetError> {
    // Older kernels do as much of it as they can.
    let abi = ABI::V3;
    let folders = READABLE.into_iter().chain([model]);
    let done = Ruleset::default()
        .handle_access(AccessFs::from_all(abi))?
        .create()?
        .add_rules(path_beneath_rules(folders, AccessFs::from_read(abi)))?
        .restrict_self()?;
    Ok(done.ruleset != RulesetStatus::NotEnforced)
}

/// All of them have to hold: the number of an argument, and what it has to be.
fn when(conditions: &[(u8, SeccompCmpOp, u32)]) -> Option<SeccompRule> {
    let conditions = conditions.iter().map(|(argument, is, value)| {
        let length = SeccompCmpArgLen::Dword;
        SeccompCondition::new(*argument, length, is.clone(), u64::from(*value)).ok()
    });
    SeccompRule::new(conditions.collect::<Option<_>>()?).ok()
}

const fn refusal() -> SeccompAction {
    SeccompAction::Errno(libc::EPERM.unsigned_abs())
}

fn program(calls: Calls, others: SeccompAction, these: SeccompAction) -> Option<BpfProgram> {
    let here = std::env::consts::ARCH.try_into().ok()?;
    SeccompFilter::new(calls, others, these, here).ok()?.try_into().ok()
}

#[cfg(test)]
mod tests;
