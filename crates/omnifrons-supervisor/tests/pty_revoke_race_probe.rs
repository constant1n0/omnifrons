//! NOT FOR MERGING. A deterministic OS-level probe for the hypothesis
//! behind the rare macOS spawn failure `Bad file descriptor (os error 9)`
//! (`hunt/pty-spawn-revoke-race`; run by `.github/workflows/pty-revoke-race-hunt.yml`).
//!
//! Hypothesis: on macOS a session-leader child's exit closes its
//! descriptors first, then drains, then revokes its controlling terminal.
//! The supervisor closes the PTY master as soon as its reader sees the
//! slave's last close, which is before the child is reaped, so another
//! `openpty` can be handed the same pty, and the late revoke turns that new
//! slave into a revoked terminal on which `ioctl` fails with `EBADF`; the
//! next child's `ioctl(0, TIOCSCTTY)` then fails the same way.
//!
//! Two arms, each repeated `HUNT_PROBE_ROUNDS` times (default 20):
//!
//! * `master-closed-before-reap` -- today's shape. C1 is a session leader
//!   with the pty as its controlling terminal that holds no descriptor on
//!   it. Once the master reports end of input it is closed, the same pty is
//!   requested again until `openpty` hands it out, and C1 is released and
//!   reaped. The reused slave is checked before and after C1's exit, and a
//!   product-shaped child C2 is spawned on it.
//! * `master-held-until-reap` -- the candidate fix. Identical, except the
//!   master stays open until C1 is reaped. While C1 is alive `openpty` is
//!   also tried a few times, to see whether the pty is ever handed out
//!   again (`held_handed_out`). The pre-exit check does not exist here (the
//!   reuse only happens after C1 is reaped), so `pre_ok` is `na`.
//!
//! Output, raw on fd 2 (`libtest` swallows a passing test's output), one
//! summary line per arm: `pty-revoke-probe os=<os> arm=<arm> rounds=<n>
//! reused=<n> pre_ok=<n|na> post_fcntl_ok=<n> post_winsz_ebadf=<n>
//! post_write_err=<n> c2_spawn_ebadf=<n> c2_spawn_ok=<n> other=<n>
//! held_handed_out=<n>`, plus one `pty-revoke-probe-round` line for every
//! round in which something was not `ok`. Nothing measured is asserted; the
//! test fails only if setup fails or a bounded wait runs out.

#![cfg(unix)]
#![allow(unsafe_code)]

use std::ffi::CStr;
use std::io;
use std::os::fd::{AsFd as _, AsRawFd as _, OwnedFd};
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::fcntl::{FcntlArg, FdFlag, OFlag, fcntl};
use nix::libc;
use nix::pty::{OpenptyResult, Winsize, openpty};
use nix::sys::termios::Termios;
use nix::unistd::{pipe, read, write};

/// Each bounded wait gives up after this.
const BOUND: Duration = Duration::from_secs(10);
/// The most pairs one round keeps while looking for the freed pty.
const MAX_PAIRS: usize = 16;

#[cfg(target_os = "linux")]
type Request = libc::Ioctl;
#[cfg(not(target_os = "linux"))]
type Request = libc::c_ulong;

#[allow(clippy::unnecessary_cast, clippy::cast_lossless)]
fn request(value: impl Into<u64>) -> Request {
    value.into() as Request
}

fn emit(line: &str) {
    let _ = write(io::stderr(), format!("\n{line}\n").as_bytes());
}

/// `ok` or `<ERRNO>/<n>`, never containing a space.
fn errno_text(raw: i32) -> String {
    format!("{:?}/{raw}", Errno::from_raw(raw))
}

fn wait_until(mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + BOUND;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn mark(fd: &OwnedFd, nonblocking: bool) {
    fcntl(fd.as_fd(), FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC)).expect("close-on-exec must apply");
    if nonblocking {
        let flags = fcntl(fd.as_fd(), FcntlArg::F_GETFL).expect("F_GETFL must succeed");
        fcntl(
            fd.as_fd(),
            FcntlArg::F_SETFL(OFlag::from_bits_truncate(flags) | OFlag::O_NONBLOCK),
        )
        .expect("O_NONBLOCK must apply");
    }
}

struct Pair {
    master: OwnedFd,
    slave: OwnedFd,
    name: String,
}

fn tty_name(fd: &OwnedFd) -> String {
    let mut buf = [0 as libc::c_char; 128];
    // SAFETY: `buf` is a writable buffer of the length passed, and `fd` is
    // an open descriptor owned by the caller.
    let status = unsafe { libc::ttyname_r(fd.as_raw_fd(), buf.as_mut_ptr(), buf.len()) };
    if status != 0 {
        return format!("unnamed-{}", errno_text(status));
    }
    // SAFETY: `ttyname_r` succeeded, so `buf` holds a NUL-terminated string.
    unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

fn open_pair() -> Pair {
    let OpenptyResult { master, slave } =
        openpty(None::<&Winsize>, None::<&Termios>).expect("openpty must succeed");
    mark(&master, true);
    mark(&slave, false);
    let name = tty_name(&slave);
    Pair {
        master,
        slave,
        name,
    }
}

/// `fcntl(F_GETFD)` then `ioctl(TIOCGWINSZ)` then a one-byte `write` on
/// `slave`: `(fcntl, winsz, write)` as `ok` or errno text.
fn probe_fd(slave: &OwnedFd) -> (String, String, String) {
    let fcntl_result = match fcntl(slave.as_fd(), FcntlArg::F_GETFD) {
        Ok(_) => "ok".to_string(),
        Err(error) => errno_text(error as i32),
    };
    let mut size = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: `size` is a valid `winsize` the call may write.
    let status = unsafe { libc::ioctl(slave.as_raw_fd(), request(libc::TIOCGWINSZ), &mut size) };
    let winsz = if status < 0 {
        errno_text(io::Error::last_os_error().raw_os_error().unwrap_or(0))
    } else {
        "ok".to_string()
    };
    let wrote = match write(slave, b"x") {
        Ok(_) => "ok".to_string(),
        Err(error) => errno_text(error as i32),
    };
    (fcntl_result, winsz, wrote)
}

/// Product-shaped child on `slave`: stdio are dups of it, and the child
/// does `setsid` then `ioctl(0, TIOCSCTTY)`; with `gate`, the read end of a
/// pipe is also placed on fd 3.
fn spawn_on(mut command: Command, slave: &OwnedFd, gate: Option<&OwnedFd>) -> io::Result<Child> {
    command.stdin(Stdio::from(slave.try_clone()?));
    command.stdout(Stdio::from(slave.try_clone()?));
    command.stderr(Stdio::from(slave.try_clone()?));
    let gate_fd = gate.map(std::os::fd::AsRawFd::as_raw_fd);
    // SAFETY: the closure runs between fork and exec and calls only
    // async-signal-safe functions (`setsid`, `ioctl`, `dup2`, `fcntl`); it
    // allocates nothing and takes no lock.
    unsafe {
        command.pre_exec(move || {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::ioctl(0, request(libc::TIOCSCTTY), 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            if let Some(fd) = gate_fd {
                if fd == 3 {
                    if libc::fcntl(3, libc::F_SETFD, 0) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                } else if libc::dup2(fd, 3) < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    command.spawn()
}

/// Reads `master` until end of input (0 bytes or `EIO`), discarding data.
/// `true` once it ended within [`BOUND`].
fn master_reaches_eof(master: &OwnedFd) -> bool {
    let mut buf = [0_u8; 256];
    wait_until(|| match read(master, &mut buf) {
        Ok(0) | Err(Errno::EIO) => true,
        Ok(_) | Err(Errno::EAGAIN | Errno::EINTR) => false,
        Err(_) => true,
    })
}

fn reaped(child: &mut Child) -> bool {
    wait_until(|| matches!(child.try_wait(), Ok(Some(_))))
}

/// One round's observations, all as `ok` or errno text.
struct Round {
    name_reused: bool,
    tries: usize,
    pre: String,
    fcntl: String,
    winsz: String,
    write: String,
    c2: String,
    held_handed_out: usize,
    timeouts: String,
}

impl Round {
    fn new() -> Self {
        Self {
            name_reused: false,
            tries: 0,
            pre: "na".to_string(),
            fcntl: "na".to_string(),
            winsz: "na".to_string(),
            write: "na".to_string(),
            c2: "na".to_string(),
            held_handed_out: 0,
            timeouts: String::new(),
        }
    }
}

/// Requests pairs until one's slave is `name`, keeping each (up to
/// [`MAX_PAIRS`]) so the allocator moves on. Returns the match, if any, and
/// the number of requests.
fn find_pty(name: &str) -> (Option<Pair>, usize) {
    let mut others = Vec::new();
    for tries in 1..=MAX_PAIRS {
        let pair = open_pair();
        if pair.name == name {
            return (Some(pair), tries);
        }
        others.push(pair);
    }
    (None, MAX_PAIRS)
}

fn one_round(hold_master: bool) -> Round {
    let mut round = Round::new();
    let first = open_pair();
    let name = first.name.clone();
    let (gate_read, gate_write) = pipe().expect("pipe must succeed");
    mark(&gate_read, false);
    mark(&gate_write, false);

    // C1 keeps the session and its controlling terminal but no descriptor on it.
    let mut c1_command = Command::new("/bin/sh");
    c1_command
        .arg("-c")
        .arg("exec 0</dev/null 1>/dev/null 2>/dev/null; read _ <&3; exit 0");
    let mut c1 =
        spawn_on(c1_command, &first.slave, Some(&gate_read)).expect("spawning C1 must succeed");
    let Pair { master, slave, .. } = first;
    drop(slave);
    drop(gate_read);
    if !master_reaches_eof(&master) {
        round.timeouts.push_str("master-eof ");
    }

    let mut held = None;
    if hold_master {
        held = Some(master);
        // While C1 lives and the master is held, is the pty handed out?
        let mut extra = Vec::new();
        for _ in 0..4 {
            let pair = open_pair();
            round.held_handed_out += usize::from(pair.name == name);
            extra.push(pair);
        }
    } else {
        drop(master);
    }

    let mut reused = None;
    if !hold_master {
        let (found, tries) = find_pty(&name);
        round.tries = tries;
        if let Some(pair) = &found {
            let (f, w, _) = probe_fd(&pair.slave);
            round.pre = if f == "ok" && w == "ok" {
                "ok".to_string()
            } else {
                format!("{f},{w}")
            };
        }
        reused = found;
    }

    drop(gate_write);
    if !reaped(&mut c1) {
        round.timeouts.push_str("c1-reap ");
        let _ = c1.kill();
        let _ = c1.wait();
    }
    drop(held);
    if hold_master {
        let (found, tries) = find_pty(&name);
        round.tries = tries;
        reused = found;
    }

    if let Some(pair) = reused {
        round.name_reused = true;
        let (f, w, wrote) = probe_fd(&pair.slave);
        (round.fcntl, round.winsz, round.write) = (f, w, wrote);
        let mut c2_command = Command::new("/usr/bin/true");
        c2_command.env_clear();
        match spawn_on(c2_command, &pair.slave, None) {
            Ok(mut c2) => {
                round.c2 = "ok".to_string();
                // Keep draining: an exiting session leader waits for its
                // terminal output to drain on macOS.
                let mut buf = [0_u8; 256];
                if !wait_until(|| {
                    let _ = read(&pair.master, &mut buf);
                    matches!(c2.try_wait(), Ok(Some(_)))
                }) {
                    round.timeouts.push_str("c2-reap ");
                    let _ = c2.kill();
                    let _ = c2.wait();
                }
            }
            Err(error) => round.c2 = errno_text(error.raw_os_error().unwrap_or(0)),
        }
    }
    round
}

#[derive(Default)]
struct Totals {
    reused: usize,
    pre_ok: usize,
    post_fcntl_ok: usize,
    post_winsz_ebadf: usize,
    post_write_err: usize,
    c2_spawn_ebadf: usize,
    c2_spawn_ok: usize,
    other: usize,
    held_handed_out: usize,
    timeouts: usize,
}

fn is_ebadf(text: &str) -> bool {
    text.starts_with("EBADF")
}

fn run_arm(arm: &str, hold_master: bool, rounds: usize) {
    let os = std::env::consts::OS;
    let mut totals = Totals::default();
    for index in 1..=rounds {
        let round = one_round(hold_master);
        totals.reused += usize::from(round.name_reused);
        totals.pre_ok += usize::from(round.pre == "ok");
        totals.held_handed_out += round.held_handed_out;
        totals.timeouts += usize::from(!round.timeouts.is_empty());
        if round.name_reused {
            totals.post_fcntl_ok += usize::from(round.fcntl == "ok");
            totals.post_winsz_ebadf += usize::from(is_ebadf(&round.winsz));
            totals.post_write_err += usize::from(round.write != "ok");
            totals.c2_spawn_ebadf += usize::from(is_ebadf(&round.c2));
            totals.c2_spawn_ok += usize::from(round.c2 == "ok");
        }
        // Anything not accounted for by a named counter.
        let unnamed = round.name_reused
            && ((round.fcntl != "ok")
                || (round.winsz != "ok" && !is_ebadf(&round.winsz))
                || (round.c2 != "ok" && !is_ebadf(&round.c2)));
        totals.other += usize::from(unnamed || !round.timeouts.is_empty());
        let clean = round.name_reused
            && round.fcntl == "ok"
            && round.winsz == "ok"
            && round.write == "ok"
            && round.c2 == "ok"
            && round.timeouts.is_empty()
            && round.held_handed_out == 0
            && (hold_master || round.pre == "ok");
        if !clean {
            emit(&format!(
                "pty-revoke-probe-round os={os} arm={arm} round={index} name_reused={} tries={} \
                 pre={} fcntl={} winsz={} write={} c2={} held_handed_out={} timeouts={}",
                round.name_reused,
                round.tries,
                round.pre,
                round.fcntl,
                round.winsz,
                round.write,
                round.c2,
                round.held_handed_out,
                if round.timeouts.is_empty() {
                    "none"
                } else {
                    round.timeouts.trim_end()
                },
            ));
        }
    }
    let pre_ok = if hold_master {
        "na".to_string()
    } else {
        totals.pre_ok.to_string()
    };
    emit(&format!(
        "pty-revoke-probe os={os} arm={arm} rounds={rounds} reused={} pre_ok={pre_ok} \
         post_fcntl_ok={} post_winsz_ebadf={} post_write_err={} c2_spawn_ebadf={} \
         c2_spawn_ok={} other={} held_handed_out={}",
        totals.reused,
        totals.post_fcntl_ok,
        totals.post_winsz_ebadf,
        totals.post_write_err,
        totals.c2_spawn_ebadf,
        totals.c2_spawn_ok,
        totals.other,
        totals.held_handed_out,
    ));
    assert_eq!(
        totals.timeouts, 0,
        "{arm}: {} round(s) hit a bounded wait; see the round lines",
        totals.timeouts
    );
}

#[test]
#[ignore = "hunt only: run by .github/workflows/pty-revoke-race-hunt.yml"]
fn revoke_race_probe() {
    let rounds = std::env::var("HUNT_PROBE_ROUNDS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(20);
    run_arm("master-closed-before-reap", false, rounds);
    run_arm("master-held-until-reap", true, rounds);
}
