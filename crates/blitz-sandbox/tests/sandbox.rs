//! What a sandbox must guarantee, seen from inside a real one.
#![cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]

use blitz_sandbox::{Error, Exec, Limits, Mount, Outcome, Sandbox, Spec, State};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// All tools come from the Nix store that the development shell uses.
fn find(program: &str) -> PathBuf {
    let path = env::var_os("PATH").expect("PATH");
    let mut found = env::split_paths(&path).map(|d| d.join(program));
    let found = found.find_map(|p| fs::canonicalize(p).ok());
    found.unwrap_or_else(|| panic!("{program} is not in PATH"))
}

fn spec(work: &Path) -> Spec {
    let tools =
        ["ls", "python3", "grep", "setsid"].map(|p| find(p).parent().map(Path::to_path_buf));
    let mut path: Vec<PathBuf> = tools.into_iter().flatten().collect();
    path.push("/run/blitz/bin".into());
    let path = env::join_paths(path).expect("PATH");
    Spec {
        mounts: vec![
            Mount::ReadOnly {
                from: "/nix/store".into(),
                to: "/nix/store".into(),
            },
            Mount::ReadWrite {
                from: work.into(),
                to: "/work".into(),
            },
            Mount::Memory {
                to: "/tmp".into(),
                bytes: 16 << 20,
            },
            Mount::Text {
                to: "/etc/hosts".into(),
                text: "127.0.0.1 localhost\n".into(),
            },
        ],
        env: BTreeMap::from([("PATH".into(), path.into_string().expect("UTF-8"))]),
        directory: "/work".into(),
        shell: vec![find("bash").to_str().expect("UTF-8").into()],
        loopback: true,
        limits: Limits {
            memory_bytes: 256 << 20,
            disk_bytes: 64 << 20,
            processes: 64,
            cpus: 2,
            lifetime_secs: 120,
        },
        log_bytes: 8 << 20,
        output_bytes: 2_000,
    }
}

struct Running {
    sandbox: Sandbox,
    work: tempfile::TempDir,
}

fn open(change: impl FnOnce(&mut Spec)) -> Running {
    let work = tempfile::tempdir().expect("directory");
    let mut spec = spec(work.path());
    change(&mut spec);
    let helper = Path::new(env!("CARGO_BIN_EXE_blitz-sandbox"));
    let sandbox = Sandbox::open(helper, &spec).expect("sandbox");
    Running { sandbox, work }
}

impl Running {
    fn exec(&self, id: &str, command: &str, change: impl FnOnce(&mut Exec)) -> Outcome {
        let mut exec = Exec {
            id: id.into(),
            command: command.into(),
            kill_after_ms: Some(20_000),
            ..Exec::default()
        };
        change(&mut exec);
        self.sandbox.exec(exec).expect("outcome")
    }

    fn run(&self, id: &str, command: &str) -> String {
        let outcome = self.exec(id, command, |_| {});
        assert_eq!(outcome.state, State::Ended);
        outcome.output.head
    }
}

#[test]
#[ignore = "needs a systemd user session"]
fn commands_share_files_and_background_processes() {
    let r = open(|_| {});
    assert_eq!(r.run("1", "echo hi > a; pwd; exit 3"), "/work\n");
    assert_eq!(r.exec("2", "cat a; exit 3", |_| {}).exit, Some(3));
    assert_eq!(fs::read(r.work.path().join("a")).expect("file"), b"hi\n");
    let serve = "python3 -m http.server 8000 --bind 127.0.0.1 >/dev/null 2>&1 &";
    assert_eq!(r.run("3", serve), "");
    let fetch = "import urllib.request as u, time
for _ in range(100):
    try: print(u.urlopen('http://localhost:8000/a').read()); break
    except OSError: time.sleep(0.05)";
    assert_eq!(r.run("4", &format!("python3 -c \"{fetch}\"")), "b'hi\\n'\n");
}

#[test]
#[ignore = "needs a systemd user session"]
fn the_host_is_out_of_reach() {
    let r = open(|_| {});
    let home = env::var("HOME").expect("HOME");
    let missing = r.run(
        "1",
        &format!("ls {home} /sys /root /var 2>&1 | grep -vc 'No such'"),
    );
    assert_eq!(missing, "0\n");
    assert_eq!(r.run("2", "ls -d /proc/[0-9]* | wc -l").trim(), "4");
    assert_eq!(
        r.run("3", "env | cut -d= -f1 | sort | tr '\\n' ' '"),
        "PATH PWD SHLVL _ "
    );
    for (id, write) in ["/nix/store/x", "/etc/hosts", "/run/blitz/sandbox"]
        .iter()
        .enumerate()
    {
        let result = r.exec(&format!("w{id}"), &format!("echo x > {write}"), |_| {});
        assert_ne!(result.exit, Some(0), "{write}");
    }
    let connect = "import socket
for a in [('1.1.1.1', 53), ('100.100.100.100', 53), ('192.168.1.1', 80)]:
    try: socket.create_connection(a, 1); print('reached', a)
    except OSError as e: print(e.errno)";
    assert_eq!(
        r.run("4", &format!("python3 -c \"{connect}\"")),
        "101\n101\n101\n"
    );
}

#[test]
#[ignore = "needs a systemd user session"]
fn kernel_interfaces_are_denied() {
    let r = open(|spec| spec.loopback = false);
    let probe = "import ctypes, socket
libc = ctypes.CDLL(None, use_errno=True)
def call(*a):
    ctypes.set_errno(0); libc.syscall(*a); return ctypes.get_errno()
print(call(272, 0x10000000), call(101, 0, 0, 0, 0), call(425, 1, 0), call(165, 0, 0, 0, 0, 0), call(435, 0, 0))
for f in (socket.AF_INET, socket.AF_INET6, socket.AF_NETLINK, socket.AF_PACKET):
    try: socket.socket(f); print('open')
    except OSError as e: print(e.errno)
socket.socketpair(); print('unix')";
    // unshare, ptrace, io_uring_setup, mount, clone3 on x86-64.
    let expected = "1 1 1 1 38\n97\n97\n97\n97\nunix\n";
    if cfg!(target_arch = "x86_64") {
        assert_eq!(r.run("1", &format!("python3 -c \"{probe}\"")), expected);
    }
}

#[test]
#[ignore = "needs a systemd user session"]
fn a_deadline_ends_the_command_and_nothing_else() {
    let r = open(|_| {});
    r.run("1", "sleep 60 & echo $! > earlier");
    let started = Instant::now();
    let late = r.exec(
        "2",
        "echo begin; setsid sleep 61 & sleep 62; echo never",
        |e| {
            e.kill_after_ms = Some(300);
        },
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(late.timed_out);
    assert_eq!(
        (late.exit, late.output.head.as_str()),
        (Some(137), "begin\n")
    );
    let left = "cat /proc/[0-9]*/cmdline 2>/dev/null | tr '\\0' ' ' | grep -o 'sleep [0-9][0-9]' | sort -u";
    assert_eq!(r.run("3", left), "sleep 60\n");
}

#[test]
#[ignore = "needs a systemd user session"]
fn a_command_can_yield_and_be_followed() {
    let r = open(|_| {});
    let yields = |e: &mut Exec| {
        e.kill_after_ms = None;
        e.yield_after_ms = Some(200);
    };
    let first = r.exec("a", "echo one; sleep 1; echo two; exit 4", yields);
    assert_eq!(first.state, State::Running);
    assert_eq!(first.output.head, "one\n");
    assert_eq!(r.run("s", "job status | grep ^a"), "a\trunning\n");
    let waited = r.run("b", "job wait a");
    assert_eq!(waited, "one\ntwo\n\n[job a ended with 4]\n");
    // Asking again does not run it again.
    let again = r.exec("a", "echo other", |_| {});
    assert_eq!(
        (again.exit, again.output.head.as_str()),
        (Some(4), "one\ntwo\n")
    );

    r.exec("c", "sleep 70", yields);
    assert_eq!(r.run("d", "job cancel c"), "killed 2 processes\n");
    assert_eq!(r.exec("c", "", |_| {}).exit, Some(137));
}

#[test]
#[ignore = "needs a systemd user session"]
fn nothing_outlives_a_command_that_runs_alone() {
    let r = open(|_| {});
    r.exec("1", "setsid sleep 63 & exit 0", |e| e.alone = true);
    let left = "cat /proc/[0-9]*/cmdline 2>/dev/null | tr '\\0' ' ' | grep -c 'sleep 6[3]'";
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(r.run("2", left), "0\n");
}

#[test]
#[ignore = "needs a systemd user session"]
fn exhaustion_hits_the_command_and_not_the_sandbox() {
    let r = open(|_| {});
    let hog = r.exec("1", "python3 -c 'x = bytearray(10**9)'", |_| {});
    assert!(hog.out_of_memory);
    assert_eq!(hog.exit, Some(137));

    let bomb = r.exec("2", "f() { f | f & }; f; sleep 5", |e| {
        e.kill_after_ms = Some(1_000);
    });
    assert!(bomb.timed_out);

    let endless = r.exec("3", "yes 0123456789", |_| {});
    assert_ne!(endless.exit, Some(0));
    assert!(endless.output.tail.is_some());
    assert!(endless.output.bytes <= 8 << 20);
    // Full logs are reported, and can be cleaned up from inside.
    assert!(r.exec("4", "echo lost", |_| {}).output.full);
    let cleaned = r.exec("5", "rm /out/3/log; echo alive", |_| {}).output;
    assert_eq!((cleaned.head.as_str(), cleaned.full), ("alive\n", false));
    let full = r.run("6", "head -c 20000000 /dev/zero > /tmp/x || echo refused");
    assert!(full.contains("No space left") && full.contains("refused"));
}

#[test]
#[ignore = "needs a systemd user session"]
fn files_have_a_limit_together() {
    let r = open(|_| {});
    r.run("1", "sleep 60 & echo $! > p");
    let greedy = r.exec("2", "cat /dev/zero > a", |_| {});
    assert!(greedy.out_of_disk && !greedy.timed_out);
    assert_eq!(greedy.exit, Some(137));
    let size = fs::metadata(r.work.path().join("a")).expect("file").len();
    assert!(size > 64 << 20);
    // It is said once more, for commands that ran in the background.
    assert!(r.exec("3", "ls", |_| {}).out_of_disk);
    let clean = r.exec("4", "rm a; sleep 1; echo ok", |_| {});
    assert_eq!(
        (clean.output.head.as_str(), clean.out_of_disk),
        ("ok\n", false)
    );
    let small = r.exec(
        "5",
        "head -c 30000000 /dev/zero > b; sleep 1; echo ok",
        |_| {},
    );
    assert_eq!(
        (small.output.head.as_str(), small.out_of_disk),
        ("ok\n", false)
    );
}

#[test]
#[ignore = "needs a systemd user session"]
fn limits_are_visible() {
    let r = open(|_| {});
    assert_eq!(r.run("1", "nproc"), "2\n");
    assert_eq!(r.run("2", "head -1 /proc/meminfo"), "MemTotal: 262144 kB\n");
}

#[test]
#[ignore = "needs a systemd user session"]
fn long_commands_and_odd_output_pass() {
    let r = open(|_| {});
    let long = format!("cat <<'E' | wc -c\n{}\nE", "x".repeat(400_000));
    assert_eq!(r.run("1", &long), "400001\n");
    let odd = r.run("2", "printf '\\377\\000\\033[0m'");
    assert_eq!(odd, "\u{fffd}\0\u{1b}[0m");
    assert_eq!(r.run("3", "cat"), "", "input is closed");
}

#[test]
#[ignore = "needs a systemd user session"]
fn commands_run_at_the_same_time() {
    let r = open(|_| {});
    let started = Instant::now();
    std::thread::scope(|s| {
        for i in 0..8 {
            let r = &r;
            s.spawn(move || assert_eq!(r.run(&format!("p{i}"), "sleep 1; echo x"), "x\n"));
        }
    });
    assert!(started.elapsed() < Duration::from_secs(4));
}

#[test]
#[ignore = "needs a systemd user session"]
fn a_lost_sandbox_is_reported_and_leaves_nothing() {
    let r = open(|_| {});
    let killed = r.sandbox.exec(Exec {
        id: "1".into(),
        command: "kill -KILL 1; kill -TERM 1; echo still here".into(),
        ..Exec::default()
    });
    assert_eq!(killed.expect("alive").output.head, "still here\n");

    let marker = format!("sleep 9{}", std::process::id());
    r.run("2", &format!("{marker} & sleep 0.2"));
    let running = || {
        let all = fs::read_dir("/proc").expect("/proc").flatten();
        all.filter_map(|p| fs::read(p.path().join("cmdline")).ok())
            .any(|c| {
                String::from_utf8_lossy(&c)
                    .replace('\0', " ")
                    .contains(&marker)
            })
    };
    assert!(running());
    drop(r.sandbox);
    assert!(!running());
}

#[test]
#[ignore = "needs a systemd user session"]
fn a_sandbox_that_cannot_start_says_why() {
    let work = tempfile::tempdir().expect("directory");
    let mut spec = spec(work.path());
    spec.directory = "/missing".into();
    let helper = Path::new(env!("CARGO_BIN_EXE_blitz-sandbox"));
    assert!(matches!(
        Sandbox::open(helper, &spec),
        Err(Error::NotOpened(_))
    ));
    let r = open(|_| {});
    for id in ["", "../x", "a b"] {
        let refused = r.sandbox.exec(Exec {
            id: id.into(),
            ..Exec::default()
        });
        assert!(matches!(refused, Err(Error::Refused(_))));
    }
}
