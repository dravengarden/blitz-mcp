//! The seccomp-BPF program every sandboxed process runs under.
//!
//! bubblewrap installs it (`--seccomp FD`) after its own namespace setup and
//! immediately before `exec`, with `no_new_privs` set, so the filter covers
//! the whole sandboxed process tree but not bubblewrap's setup.
//!
//! Policy: default allow, with a fixed denylist of kernel attack surface that
//! ordinary programs do not need (modeled on the Flatpak and container defaults).
//! The sandbox already runs with every namespace unshared, all capabilities
//! dropped and no network; the filter narrows the syscall surface that remains
//! reachable from inside it.
//!
//! - a foreign syscall ABI (another `AUDIT_ARCH`, or x32 on x86-64) kills the
//!   process;
//! - denied syscalls fail with `EPERM`;
//! - `clone` creating any namespace fails with `EPERM`; `clone3`, whose flags
//!   live in user memory the filter cannot inspect, fails with `ENOSYS` so libc
//!   falls back to `clone`;
//! - `socket` and `socketpair` outside the allowed families fail with
//!   `EAFNOSUPPORT`;
//! - native AIO (`io_setup`) fails with `ENOSYS`, so the host-wide
//!   `aio-max-nr` pool cannot be drained;
//! - `ioctl` `TIOCSTI` and `TIOCLINUX` (terminal injection) fail with `EPERM`;
//! - `personality` other than a query fails with `EPERM`.

const LD_W_ABS: u16 = 0x20;
const JEQ_K: u16 = 0x15;
const JGE_K: u16 = 0x35;
const JSET_K: u16 = 0x45;
const RET_K: u16 = 0x06;

const RET_ALLOW: u32 = 0x7fff_0000;
const RET_KILL_PROCESS: u32 = 0x8000_0000;
const RET_ERRNO: u32 = 0x0005_0000;

const OFF_NR: u32 = 0;
const OFF_ARCH: u32 = 4;
/// Low 32 bits of argument `i` (little-endian `seccomp_data`).
const fn arg_lo(i: u32) -> u32 {
    16 + 8 * i
}

const EPERM: u32 = 1;
const ENOSYS: u32 = 38;
const EAFNOSUPPORT: u32 = 97;

const CLONE_NEW_ANY: u32 = 0x0000_0080 // CLONE_NEWTIME
    | 0x0002_0000 // CLONE_NEWNS
    | 0x0200_0000 // CLONE_NEWCGROUP
    | 0x0400_0000 // CLONE_NEWUTS
    | 0x0800_0000 // CLONE_NEWIPC
    | 0x1000_0000 // CLONE_NEWUSER
    | 0x2000_0000 // CLONE_NEWPID
    | 0x4000_0000; // CLONE_NEWNET

const AF_UNIX: u32 = 1;
const AF_INET: u32 = 2;
const AF_INET6: u32 = 10;
const TIOCSTI: u32 = 0x5412;
const TIOCLINUX: u32 = 0x541c;
const PER_QUERY: u32 = 0xffff_ffff;

#[cfg(target_arch = "x86_64")]
mod arch {
    pub const AUDIT_ARCH: u32 = 0xc000_003e;
    /// x32 syscalls set this bit; they are a separate ABI.
    pub const X32_BIT: Option<u32> = Some(0x4000_0000);
    pub const ONLY: &[libc::c_long] = &[libc::SYS_ioperm, libc::SYS_iopl, libc::SYS_uselib];
}

#[cfg(target_arch = "aarch64")]
mod arch {
    pub const AUDIT_ARCH: u32 = 0xc000_00b7;
    pub const X32_BIT: Option<u32> = None;
    pub const ONLY: &[libc::c_long] = &[];
}

#[derive(Clone, Copy)]
struct Insn {
    code: u16,
    jt: u8,
    jf: u8,
    k: u32,
}

const fn stmt(code: u16, k: u32) -> Insn {
    Insn {
        code,
        jt: 0,
        jf: 0,
        k,
    }
}

const fn jump(code: u16, k: u32, jt: u8, jf: u8) -> Insn {
    Insn { code, jt, jf, k }
}

const DENIED: &[libc::c_long] = &[
    libc::SYS_acct,
    libc::SYS_add_key,
    libc::SYS_adjtimex,
    libc::SYS_bpf,
    libc::SYS_chroot,
    libc::SYS_clock_adjtime,
    libc::SYS_clock_settime,
    libc::SYS_delete_module,
    libc::SYS_fanotify_init,
    libc::SYS_finit_module,
    libc::SYS_fsconfig,
    libc::SYS_fsmount,
    libc::SYS_fsopen,
    libc::SYS_fspick,
    libc::SYS_init_module,
    libc::SYS_io_uring_enter,
    libc::SYS_io_uring_register,
    libc::SYS_io_uring_setup,
    libc::SYS_kcmp,
    libc::SYS_kexec_file_load,
    libc::SYS_kexec_load,
    libc::SYS_keyctl,
    libc::SYS_lookup_dcookie,
    libc::SYS_mount,
    libc::SYS_mount_setattr,
    libc::SYS_move_mount,
    libc::SYS_name_to_handle_at,
    libc::SYS_open_by_handle_at,
    libc::SYS_open_tree,
    libc::SYS_perf_event_open,
    libc::SYS_pidfd_getfd,
    libc::SYS_pivot_root,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    libc::SYS_ptrace,
    libc::SYS_quotactl,
    libc::SYS_reboot,
    libc::SYS_request_key,
    libc::SYS_setdomainname,
    libc::SYS_sethostname,
    libc::SYS_setns,
    libc::SYS_settimeofday,
    libc::SYS_swapoff,
    libc::SYS_swapon,
    libc::SYS_syslog,
    libc::SYS_umount2,
    libc::SYS_unshare,
    libc::SYS_userfaultfd,
    libc::SYS_vhangup,
];

/// Syscall numbers are small and positive.
fn nr(number: libc::c_long) -> u32 {
    u32::try_from(number).unwrap_or(u32::MAX)
}

/// The filter as `struct sock_filter[]` bytes in native byte order.
///
/// `internet` also allows IPv4 and IPv6 sockets. The sandbox has no network, so
/// they reach only its own loopback.
pub fn program(internet: bool) -> Vec<u8> {
    let mut p = vec![
        stmt(LD_W_ABS, OFF_ARCH),
        jump(JEQ_K, arch::AUDIT_ARCH, 1, 0),
        stmt(RET_K, RET_KILL_PROCESS),
        stmt(LD_W_ABS, OFF_NR),
    ];
    if let Some(bit) = arch::X32_BIT {
        p.push(jump(JGE_K, bit, 0, 1));
        p.push(stmt(RET_K, RET_KILL_PROCESS));
    }
    for number in DENIED.iter().chain(arch::ONLY) {
        p.push(jump(JEQ_K, nr(*number), 0, 1));
        p.push(stmt(RET_K, RET_ERRNO | EPERM));
    }
    p.push(jump(JEQ_K, nr(libc::SYS_clone3), 0, 1));
    p.push(stmt(RET_K, RET_ERRNO | ENOSYS));

    p.push(jump(JEQ_K, nr(libc::SYS_clone), 0, 4));
    p.push(stmt(LD_W_ABS, arg_lo(0)));
    p.push(jump(JSET_K, CLONE_NEW_ANY, 0, 1));
    p.push(stmt(RET_K, RET_ERRNO | EPERM));
    p.push(stmt(RET_K, RET_ALLOW));

    let families: &[u32] = if internet {
        &[AF_UNIX, AF_INET, AF_INET6]
    } else {
        &[AF_UNIX]
    };
    for number in [libc::SYS_socket, libc::SYS_socketpair] {
        let count = u8::try_from(families.len()).unwrap_or(u8::MAX);
        p.push(jump(JEQ_K, nr(number), 0, count + 3));
        p.push(stmt(LD_W_ABS, arg_lo(0)));
        for (family, left) in families.iter().zip((1..=count).rev()) {
            p.push(jump(JEQ_K, *family, left, 0));
        }
        p.push(stmt(RET_K, RET_ERRNO | EAFNOSUPPORT));
        p.push(stmt(RET_K, RET_ALLOW));
    }

    p.push(jump(JEQ_K, nr(libc::SYS_io_setup), 0, 1));
    p.push(stmt(RET_K, RET_ERRNO | ENOSYS));

    p.push(jump(JEQ_K, nr(libc::SYS_ioctl), 0, 5));
    p.push(stmt(LD_W_ABS, arg_lo(1)));
    p.push(jump(JEQ_K, TIOCSTI, 2, 0));
    p.push(jump(JEQ_K, TIOCLINUX, 1, 0));
    p.push(stmt(RET_K, RET_ALLOW));
    p.push(stmt(RET_K, RET_ERRNO | EPERM));

    p.push(jump(JEQ_K, nr(libc::SYS_personality), 0, 4));
    p.push(stmt(LD_W_ABS, arg_lo(0)));
    p.push(jump(JEQ_K, PER_QUERY, 1, 0));
    p.push(stmt(RET_K, RET_ERRNO | EPERM));
    p.push(stmt(RET_K, RET_ALLOW));

    p.push(stmt(RET_K, RET_ALLOW));

    p.iter()
        .flat_map(|i| {
            let mut bytes = i.code.to_ne_bytes().to_vec();
            bytes.extend([i.jt, i.jf]);
            bytes.extend(i.k.to_ne_bytes());
            bytes
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_jump_stays_inside_the_program() {
        for bytes in [program(false), program(true)] {
            let count = bytes.len() / 8;
            assert_eq!(bytes.len() % 8, 0);
            assert!(count < 4096, "BPF_MAXINSNS");
            for (index, i) in bytes.chunks(8).enumerate() {
                if u16::from_ne_bytes([i[0], i[1]]) & 0x07 == 0x05 {
                    assert!(index + 1 + usize::from(i[2].max(i[3])) < count);
                }
            }
            let last = &bytes[bytes.len() - 8..];
            assert_eq!(u16::from_ne_bytes([last[0], last[1]]), RET_K);
        }
    }
}
