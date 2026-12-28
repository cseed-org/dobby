//! Takes away from this process what it never needs. It gets only sound, but code in the speech libraries or
//! their model could still turn against Dobby, as whose user it runs, in the same container.
//!
//! What is refused fails with an error, as it does without permission, so a library that asks for something
//! it can do without goes on.

use landlock::{
    ABI, AccessFs, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetError, path_beneath_rules,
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

/// The network, other programs and other processes, and every change to a file that needs no open one.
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
    libc::SYS_renameat2,
    libc::SYS_mkdirat,
    libc::SYS_linkat,
    libc::SYS_symlinkat,
    libc::SYS_mknodat,
    libc::SYS_truncate,
    libc::SYS_fchmodat,
    libc::SYS_fchmodat2,
    libc::SYS_fchownat,
    libc::SYS_utimensat,
    libc::SYS_setxattr,
    libc::SYS_lsetxattr,
    libc::SYS_removexattr,
    libc::SYS_lremovexattr,
];
/// The older names of some, which newer processors don't have.
#[cfg(target_arch = "x86_64")]
const NEVER_OLD: &[c_long] = &[
    libc::SYS_creat,
    libc::SYS_unlink,
    libc::SYS_rename,
    libc::SYS_renameat,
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
const ONLY_TO_ITSELF: &[c_long] =
    &[libc::SYS_kill, libc::SYS_tgkill, libc::SYS_rt_sigqueueinfo, libc::SYS_rt_tgsigqueueinfo];

/// Opens a file, with what for in this argument.
#[cfg(target_arch = "x86_64")]
const OPENING: &[(c_long, u8)] = &[(libc::SYS_openat, 2), (libc::SYS_open, 1)];
#[cfg(not(target_arch = "x86_64"))]
const OPENING: &[(c_long, u8)] = &[(libc::SYS_openat, 2)];

/// What is refused, and when: without a rule always, and with several if one of them holds.
type Refused = BTreeMap<c_long, Vec<SeccompRule>>;

/// Before the libraries do anything, and before there is another thread: later ones inherit it. From now on,
/// files are only read, and where the kernel has Landlock, only those of the model.
pub fn close_off(model: &str) -> Option<()> {
    // Without it, reading files ends with `close_files`.
    let _ = keep_to(model);
    let mut refused: Refused =
        NEVER.iter().chain(NEVER_OLD).map(|call| (*call, Vec::new())).collect();
    let own = getpid().as_raw_nonzero().get().unsigned_abs();
    let is_other = when(0, SeccompCmpOp::Ne, own)?;
    refused.extend(ONLY_TO_ITSELF.iter().map(|call| (*call, vec![is_other.clone()])));
    for (call, flags) in OPENING {
        let has = |mask: i32, value: i32| {
            let (mask, value) = (mask.unsigned_abs(), value.unsigned_abs());
            when(*flags, SeccompCmpOp::MaskedEq(mask.into()), value)
        };
        let to_write = vec![
            has(libc::O_ACCMODE, libc::O_WRONLY)?,
            has(libc::O_ACCMODE, libc::O_RDWR)?,
            has(libc::O_CREAT, libc::O_CREAT)?,
            has(libc::O_TRUNC, libc::O_TRUNC)?,
        ];
        refused.insert(*call, to_write);
    }
    refuse(refused, false)
}

/// Once the model is loaded, and before there is any sound: no thread opens a file any more.
pub fn close_files() -> Option<()> {
    refuse(OPENING.iter().map(|(call, _)| (*call, Vec::new())).collect(), true)
}

fn keep_to(model: &str) -> Result<(), RulesetError> {
    // Older kernels do as much of it as they can.
    let abi = ABI::V3;
    let folders = READABLE.into_iter().chain([model]);
    Ruleset::default()
        .handle_access(AccessFs::from_all(abi))?
        .create()?
        .add_rules(path_beneath_rules(folders, AccessFs::from_read(abi)))?
        .restrict_self()?;
    Ok(())
}

fn when(argument: u8, is: SeccompCmpOp, value: u32) -> Option<SeccompRule> {
    let condition =
        SeccompCondition::new(argument, SeccompCmpArgLen::Dword, is, value.into()).ok()?;
    SeccompRule::new(vec![condition]).ok()
}

/// `None` if the system doesn't do it.
fn refuse(calls: Refused, in_all_threads: bool) -> Option<()> {
    let filter = SeccompFilter::new(
        calls,
        SeccompAction::Allow,
        SeccompAction::Errno(libc::EPERM.unsigned_abs()),
        std::env::consts::ARCH.try_into().ok()?,
    );
    let program: BpfProgram = filter.ok()?.try_into().ok()?;
    let done =
        if in_all_threads { apply_filter_all_threads(&program) } else { apply_filter(&program) };
    done.ok()
}
