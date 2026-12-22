/** Classic BPF seccomp filters for the sandboxed Node child. */

/** Syscall numbers as [x64, arm64]; null where the architecture has no such call. */
type Numbers = readonly [x64: number | null, arm64: number | null];

// Node does not need these. They reach the network or large, privileged or
// historically fragile parts of the kernel, or inspect other processes.
const DENIED: Readonly<Record<string, Numbers>> = {
  socket: [41, 198],
  ptrace: [101, 117],
  process_vm_readv: [310, 270],
  process_vm_writev: [311, 271],
  process_madvise: [440, 440],
  pidfd_getfd: [438, 438],
  kcmp: [312, 272],
  unshare: [272, 97],
  setns: [308, 268],
  mount: [165, 40],
  umount2: [166, 39],
  pivot_root: [155, 41],
  chroot: [161, 51],
  open_tree: [428, 428],
  move_mount: [429, 429],
  fsopen: [430, 430],
  fsconfig: [431, 431],
  fsmount: [432, 432],
  fspick: [433, 433],
  mount_setattr: [442, 442],
  name_to_handle_at: [303, 264],
  open_by_handle_at: [304, 265],
  bpf: [321, 280],
  perf_event_open: [298, 241],
  userfaultfd: [323, 282],
  add_key: [248, 217],
  request_key: [249, 218],
  keyctl: [250, 219],
  init_module: [175, 105],
  finit_module: [313, 273],
  delete_module: [176, 106],
  kexec_load: [246, 104],
  kexec_file_load: [320, 294],
  reboot: [169, 142],
  swapon: [167, 224],
  swapoff: [168, 225],
  acct: [163, 89],
  quotactl: [179, 60],
  quotactl_fd: [443, 443],
  syslog: [103, 116],
  personality: [135, 92],
  settimeofday: [164, 170],
  clock_settime: [227, 112],
  clock_adjtime: [305, 266],
  adjtimex: [159, 171],
  sethostname: [170, 161],
  setdomainname: [171, 162],
  vhangup: [153, 58],
  iopl: [172, null],
  ioperm: [173, null],
  modify_ldt: [154, null],
  vmsplice: [278, 75],
  migrate_pages: [256, 238],
  move_pages: [279, 239],
  fanotify_init: [300, 262],
  memfd_secret: [447, 447],
};
// Reported as missing, so that libc and libuv use their older fallback.
const MISSING: Readonly<Record<string, Numbers>> = {
  clone3: [435, 435],
  io_uring_setup: [425, 425],
  io_uring_enter: [426, 426],
  io_uring_register: [427, 427],
};
const CLONE: Numbers = [56, 220];
/** CLONE_NEW{NS,CGROUP,UTS,IPC,USER,PID,NET}: threads and forks do not set these. */
const CLONE_NAMESPACES = 0x7e02_0000;

const LOAD = 0x20;
const IF_EQUAL = 0x15;
const IF_AT_LEAST = 0x35;
const IF_ANY_BIT = 0x45;
const RETURN = 0x06;
const ALLOW = 0x7fff_0000;
const KILL = 0x8000_0000;
const EPERM = 0x0005_0001;
const ENOSYS = 0x0005_0026;
// Offsets in struct seccomp_data.
const NUMBER = 0;
const ARCHITECTURE = 4;
const FIRST_ARGUMENT = 16;

type Instruction = readonly [code: number, value: number, ifTrue?: number, ifFalse?: number];

/** The filter for a Node architecture, as the byte array that bubblewrap loads. */
export function seccompFilter(arch: string): Uint8Array {
  if (arch !== "x64" && arch !== "arm64")
    throw new TypeError(`No seccomp filter for the ${arch} architecture`);
  const x64 = arch === "x64";
  const pick = ([first, second]: Numbers): number | null => (x64 ? first : second);
  const refuse = (table: Readonly<Record<string, Numbers>>, action: number): Instruction[] =>
    Object.values(table)
      .map(pick)
      .filter((number) => number !== null)
      .flatMap((number): Instruction[] => [
        [IF_EQUAL, number, 0, 1],
        [RETURN, action],
      ]);
  const program: Instruction[] = [
    [LOAD, ARCHITECTURE],
    [IF_EQUAL, x64 ? 0xc000_003e : 0xc000_00b7, 1, 0],
    [RETURN, KILL],
    [LOAD, NUMBER],
    // The x32 interface has other numbers for the same calls.
    ...(x64
      ? ([
          [IF_AT_LEAST, 0x4000_0000, 0, 1],
          [RETURN, ENOSYS],
        ] as const)
      : []),
    ...refuse(DENIED, EPERM),
    ...refuse(MISSING, ENOSYS),
    [IF_EQUAL, pick(CLONE) ?? 0, 0, 3],
    [LOAD, FIRST_ARGUMENT],
    [IF_ANY_BIT, CLONE_NAMESPACES, 0, 1],
    [RETURN, EPERM],
    [RETURN, ALLOW],
  ];
  const bytes = new DataView(new ArrayBuffer(program.length * 8));
  program.forEach(([code, value, ifTrue = 0, ifFalse = 0], index) => {
    bytes.setUint16(index * 8, code, true);
    bytes.setUint8(index * 8 + 2, ifTrue);
    bytes.setUint8(index * 8 + 3, ifFalse);
    bytes.setUint32(index * 8 + 4, value, true);
  });
  return new Uint8Array(bytes.buffer);
}
