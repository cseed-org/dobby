//! Asks the two lists as the kernel does, also for what no test can try without `unsafe`. That the kernel keeps
//! to them is in `tests/process.rs`.

use super::*;
use seccompiler::sock_filter;

const OWN: u32 = 4242;
const YES: u32 = libc::SECCOMP_RET_ALLOW;
const NO: u32 = libc::SECCOMP_RET_ERRNO | libc::EPERM.unsigned_abs();
/// The number of another process, of a group of them, and of all.
const OTHERS: [u32; 3] = [1, 0, u32::MAX];

/// What the kernel would do. It knows only the few instructions that seccompiler writes.
fn run(program: &[sock_filter], call: c_long, arguments: &[u32]) -> u32 {
    let architecture = if cfg!(target_arch = "x86_64") { 0xC000_003E } else { 0xC000_00B7 };
    let word = |at: u32| match at {
        0 => u32::try_from(call).unwrap(),
        4 => architecture,
        _ => {
            assert!(at >= 16 && at.is_multiple_of(8), "it looks at {at}");
            arguments.get((at as usize - 16) / 8).copied().unwrap_or_default()
        }
    };
    let (mut next, mut value) = (0, 0);
    loop {
        let step = &program[next];
        next += 1;
        let holds = match step.code {
            0x20 => {
                value = word(step.k);
                continue;
            }
            0x54 => {
                value &= step.k;
                continue;
            }
            0x05 => {
                next += step.k as usize;
                continue;
            }
            0x06 => return step.k,
            0x15 => value == step.k,
            0x25 => value > step.k,
            0x35 => value >= step.k,
            other => panic!("instruction {other:#x}"),
        };
        next += usize::from(if holds { step.jt } else { step.jf });
    }
}

#[test]
fn nothing_on_the_list_works_in_either_step() {
    let steps = [while_loading(OWN).unwrap(), while_listening(OWN).unwrap()];
    for (step, program) in steps.iter().enumerate() {
        for call in NEVER.iter().chain(NEVER_OLD) {
            assert_eq!(run(program, *call, &[]), NO, "step {step}, call {call}");
        }
        for call in [libc::SYS_kill, libc::SYS_tgkill] {
            assert_eq!(run(program, call, &[OWN]), YES);
            for other in OTHERS {
                assert_eq!(run(program, call, &[other]), NO, "step {step}, process {other}");
            }
        }
        for command in [8, 10, 15] {
            assert_eq!(run(program, libc::SYS_fcntl, &[3, command]), NO, "step {step}");
        }
        for call in ABOUT_A_PROCESS {
            assert_eq!(run(program, *call, &[1]), NO, "step {step}, call {call}");
        }
        // As the C library starts a program.
        let program_flags = (libc::CLONE_VM | libc::CLONE_VFORK | libc::SIGCHLD).unsigned_abs();
        for flags in [program_flags, libc::SIGCHLD.unsigned_abs()] {
            assert_eq!(run(program, libc::SYS_clone, &[flags]), NO, "step {step}");
        }
    }
}

#[test]
fn while_it_loads_it_opens_files_only_to_read_and_starts_threads() {
    let program = while_loading(OWN).unwrap();
    for (call, flags) in OPENING {
        let open = |how: i32| {
            let mut arguments = [0; 4];
            arguments[usize::from(*flags)] = how.unsigned_abs();
            run(&program, *call, &arguments)
        };
        assert_eq!(open(libc::O_RDONLY | libc::O_CLOEXEC), YES);
        for how in [libc::O_WRONLY, libc::O_RDWR, libc::O_CREAT, libc::O_TRUNC] {
            assert_eq!(open(how | libc::O_CLOEXEC), NO, "{how:#o}");
        }
    }
    for (call, own) in ABOUT_A_PROCESS.iter().flat_map(|call| [(call, 0), (call, OWN)]) {
        assert_eq!(run(&program, *call, &[own]), YES, "call {call}");
    }
    let thread = libc::CLONE_VM | libc::CLONE_SIGHAND | libc::CLONE_THREAD;
    assert_eq!(run(&program, libc::SYS_clone, &[thread.unsigned_abs()]), YES);
    let without = without_clone3().unwrap();
    let missing = libc::SECCOMP_RET_ERRNO | libc::ENOSYS.unsigned_abs();
    assert_eq!(run(&without, libc::SYS_clone3, &[]), missing);
    assert_eq!(run(&without, libc::SYS_clone, &[]), YES);
    assert_eq!(run(&program, libc::SYS_fcntl, &[3, libc::F_GETFL.unsigned_abs()]), YES);
    for call in [libc::SYS_mmap, libc::SYS_read] {
        assert_eq!(run(&program, call, &[]), YES, "call {call}");
    }
}

#[test]
fn while_it_listens_only_the_short_list_works() {
    let program = while_listening(OWN).unwrap();
    for call in ALLOWED {
        assert_eq!(run(&program, *call, &[]), YES, "call {call}");
    }
    // A process that it leaves behind would keep what was said. And prctl could open its memory to others.
    let others = [libc::SYS_openat, libc::SYS_clone, libc::SYS_clone3, libc::SYS_prctl];
    // Also what a later kernel adds.
    for call in others.into_iter().chain(470..1000) {
        assert_eq!(run(&program, call, &[]), NO, "call {call}");
    }
    let working = (0..470).filter(|call| run(&program, *call, &[OWN]) == YES).count();
    assert_eq!(working, ALLOWED.len() + 2);
    let command = |command: i32| run(&program, libc::SYS_fcntl, &[3, command.unsigned_abs()]);
    assert_eq!(command(libc::F_GETFD), YES);
    for other in [libc::F_DUPFD, libc::F_SETFD, libc::F_GETFL, libc::F_SETFL] {
        assert_eq!(command(other), NO, "command {other}");
    }
    // Another way to ask for the same on some amd64 kernels.
    #[cfg(target_arch = "x86_64")]
    for call in (0..600).map(|call| call | 0x4000_0000) {
        assert_eq!(run(&program, call, &[OWN]), NO, "call {call:#x}");
    }
}
