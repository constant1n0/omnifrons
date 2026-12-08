//! Test-only helper binary: a synthetic `stream-json` agent CLI, standing
//! in for a real built-in-adapter target
//! (`crates/omnifrons-adapters/src/line_agent.rs`) in this crate's own
//! adapter-launch tests (`tests/adapter_launch.rs`, `tests/adapter_events.rs`).
//!
//! Deliberately always built (no cargo feature gate), exactly like
//! `demo-harness`: tests reach it via `env!("CARGO_BIN_EXE_fake-agent")`.
//! This crate has no dependency on `serde_json` (`docs/spike-log.md` §
//! Slice 3: `omnifrons-supervisor`'s own dependency table stays unchanged),
//! so every JSON line below is hand-built with a small, deliberately
//! minimal escaper -- sufficient for the fixed, self-controlled content
//! this binary ever emits, never a general-purpose JSON writer.
//!
//! Default behavior (no flags, or `--exit-code`/`--no-eof` only): reads
//! stdin to EOF (unless `--no-eof`), then emits, one per stdout line:
//! 1. `{"type":"system","subtype":"init","cwd":...,"model":"fake-model","session_id":"fake-session"}`,
//!    with `cwd` this process's own observed working directory;
//! 2. one assistant `text` block per prompt line read from stdin, each
//!    echoing that line verbatim;
//! 3. one assistant `tool_use` block (`name: "write_file"`, `input:
//!    {"path": "notes.md"}`);
//! 4. one deliberately truncated line, `{"type":"assistant"` (no closing
//!    brace);
//! 5. one stderr line, `diagnostic: hello`;
//! 6. one assistant `text` block whose text is this process's own full
//!    environment, as `KEY=VALUE` lines joined by `\n` (embedded, JSON-
//!    escaped, inside that one text field) -- so a test can read exactly
//!    what environment this child actually observed;
//! 7. `{"type":"result","subtype":"success"}`.
//!
//! Then exits with the code `--exit-code N` requested (default `0`).
//!
//! `--flood N`: emits `N` assistant `text` lines (`"flood <n>"`) with no
//! inter-line sleeping at all, then exits -- for deterministically
//! overflowing an undrained output-delivery channel
//! (`tests/adapter_events.rs`).
//!
//! `--huge-line N`: emits exactly one assistant `text` line whose `text`
//! field is `N` bytes of padding, then exits -- for exercising
//! `LineAssembler`'s truncation cap (`tests/adapter_events.rs`).
//!
//! `--stdin-byte-count`: reads stdin to EOF and prints exactly one plain
//! line, `stdin-byte-count <n>`, with the number of bytes read, then exits
//! -- for proving a `StdinPlan::Null` launch really hands the child an
//! empty stdin on every platform (`tests/approved_launch.rs`).
//!
//! Spike slice 4's pseudo-terminal modes (`tests/pty_launch.rs`):
//!
//! `--pty-report`: prints `isatty stdin=<bool> stdout=<bool>
//! stderr=<bool>`, then `TERM=<value>`, `COLUMNS=<value>`, and
//! `LINES=<value>` (the three values the supervisor itself sets on a PTY
//! child), then one `env-keys <K1> <K2> ...` line naming every
//! environment key this process observes -- names only, never values --
//! and exits 0.
//!
//! `--pty-echo`: reads one line from stdin and prints `typed: <line>`
//! (line terminator stripped), then exits 0.
//!
//! `--pty-ready-echo` (`tests/pty_input.rs`): turns its terminal's echo
//! off (unix, when stdin is a terminal), prints `ready`, then reads lines
//! from stdin until EOF and prints each as `typed: <line>` (line
//! terminator stripped), every ASCII control byte rendered visibly as
//! `\xNN` (ESC as the four characters `\x1b`), then exits 0. Echo is off
//! so that input typed after `ready` is never echoed into the middle of a
//! report line: echo and the child's own writes share the terminal's
//! output, and nothing aligns them on line boundaries.
//!
//! `--pty-hold-until <path>` (`tests/pty_input.rs`): turns its terminal's
//! echo off like `--pty-ready-echo`, prints `ready`, then never reads stdin
//! -- so the terminal's input queue fills -- and exits 0 on its own once
//! `<path>` exists, or after [`DESCENDANT_LIFETIME_SECS`] at the latest, so
//! a test chooses the moment the terminal hangs up without calling `stop`.
//!
//! `--pty-corpus`: writes the shared terminal corpus
//! (`omnifrons_app::terminal_normalizer::corpus::bytes`) to stdout
//! verbatim, then a newline and a final `corpus-done` line, and exits 0.
//!
//! `--pty-ignore-sigterm` (unix): installs the demo harness's own
//! `SIGTERM`-ignore disposition, prints `ready` once it is in place (the
//! synchronization point a test waits on before calling `stop`), then
//! sleeps until killed.
//!
//! `--report-inherited-fds` (unix; `tests/fixture_reports_inherited_fds.rs`):
//! scans descriptors 3..255 first thing, classifies each `tty` (refined to
//! `tty-master`/`tty-slave` on Linux) or `other` (refined to `memfd` on
//! Linux when it is a `memfd_create`d file -- see
//! `tests/concurrent_sealed_spawn_fd_inheritance.rs`), prints `inherited-fds
//! tty=<n> other=<n> list=<fd>:<kind>,...`, waits for that line to be read
//! (`tcdrain`), then exits 0. A correctly spawned pty child reaches its
//! slave only as 0, 1 and 2, so whatever it lists came from its parent:
//! what the environment left open, or a descriptor a launch leaked.
//!
//! Descendant-containment modes (unix; `tests/descendant_containment.rs`),
//! every one of them self-bounding: each sleeps at most
//! [`DESCENDANT_LIFETIME_SECS`] and then exits on its own, so a test that
//! fails to contain what it spawned still leaves nothing running on a
//! developer's machine or a CI runner.
//!
//! `--spawn-escaping-descendant`: spawns this same binary as a child in
//! `--setsid-sleep` mode -- a descendant that leaves the process group
//! `killpg` targets, exactly the VP-001 `VP-S6` shape -- prints
//! `descendant-pid <pid>` once it exists (the synchronization point a test
//! waits on before calling `stop`), then sleeps out its own lifetime.
//!
//! `--spawn-stubborn-descendant`: the same, but the child runs
//! `--ignore-sigterm-sleep`, so it stays inside the process group and
//! simply refuses the group's `SIGTERM`.
//!
//! `--spawn-grandchild <pidfile>` (`tests/child_termination.rs`, the
//! Windows Job Object tests): spawns this same binary in
//! `--ignore-sigterm-sleep` mode (which on Windows is simply a bounded
//! sleep), waits for its handshake, writes its pid into `<pidfile>` (to a
//! sibling temporary file first, then renamed, so a reader never sees a
//! partial pid), prints `descendant-pid <pid>`, then sleeps out its own
//! lifetime. With `--exit-when <path>` this process instead exits as soon
//! as `<path>` exists (or at the lifetime bound), leaving the grandchild
//! running -- a child that exits by itself with a descendant still alive,
//! at a moment the test chooses. Both are self-bounding like every mode
//! here. `--exit-when <path>` on its own (no `--spawn-grandchild`) waits
//! the same way and then exits with `--exit-code`, with no descendant at
//! all: a child that exits by itself at a moment the test chooses.
//!
//! `--spawn-late-descendant` (unix): blocks `SIGTERM`, prints `ready`,
//! waits for the process group's `SIGTERM` to actually arrive, and only
//! then spawns an `--ignore-sigterm-sleep` descendant -- one that by
//! construction cannot appear in a census taken before that signal, which
//! is exactly the residual race the supervisor's census cannot close.
//! Prints `descendant-pid <pid>` and exits immediately afterwards.
//!
//! `--setsid-sleep` (unix): calls `setsid(2)`, leaving this process in a
//! brand-new session and process group, then sleeps out its lifetime.
//!
//! `--ignore-sigterm-sleep` (unix): installs the `SIGTERM`-ignore
//! disposition, then sleeps out its lifetime, staying in the process group
//! it was spawned into.
//!
//! Spike slice 5's outbox modes (`tests/outbox_launch.rs`; the shell's
//! own tests cannot spawn this fixture), each reading the declared run
//! subdirectory from `OMNIFRONS_OUTPUT_DIR` and never printing its value:
//!
//! `--report-output-dir`: prints `output-dir set=<bool> writable=<bool>`
//! (whether the key is set, and whether it names a directory this process
//! can create a file in), then one `env-keys <K1> <K2> ...` line -- key
//! names only, never values.
//!
//! `--write-outbox <n>`: writes `n` heavy files into the declared
//! directory, cycling a PDF, a PNG, and a ZIP by magic bytes
//! (`artifact-<i>.<ext>`), plus one Markdown note (`notes.md`) and one
//! executable-shaped file (`tool.bin`, an ELF header), then emits exactly
//! one `artifact.publish` `tool_use` line naming every even-indexed heavy
//! file by its SHA-256 -- computed by this binary's own minimal SHA-256
//! ([`sha256`]), so this crate's dependency set stays unchanged, exactly
//! as its hand-built JSON already does. `--propose-missing` additionally
//! names `ghost.pdf`, a file it never writes, so a proposal naming a
//! digest not found in the subdirectory can be exercised.
//!
//! `--plant-link`: writes `outside.bin` beside the declared directory (at
//! the outbox root), then plants `escape-link` (a symbolic link to it) and
//! `linked.bin` (a hard link to it) inside the declared directory and
//! prints `planted`; where a symbolic link cannot be created (Windows
//! without the privilege) it prints `symlink-skipped` first.

use std::fmt::Write as _;
use std::io::{BufRead as _, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// The one environment key HAP-001 adds to a launch
/// (`omnifrons_app::OUTPUT_DIR_ENV_KEY`); named here verbatim so this
/// fixture reads exactly the key the product declares.
const OUTPUT_DIR_ENV_KEY: &str = "OMNIFRONS_OUTPUT_DIR";

/// The upper bound on how long any descendant-containment mode sleeps
/// before exiting on its own.
///
/// Self-bounding is a hard requirement of these fixtures, not a
/// convenience: the whole point of `--spawn-escaping-descendant` is to
/// create a process the supervisor may fail to contain, and a fixture that
/// slept forever would then leave a stray process behind on whatever
/// machine ran the test. Long enough that a stop under test always happens
/// first (stop deadlines in these tests are seconds), short enough that a
/// stray never outlives the test run by much.
const DESCENDANT_LIFETIME_SECS: u64 = 20;

/// The flags this fixture accepts, parsed once from argv. Independent
/// switches rather than a mode enum, because several combine
/// (`--report-output-dir` with `--write-outbox`, `--exit-code` with
/// anything), which is what the tests rely on.
#[derive(Debug, Default)]
#[allow(clippy::struct_excessive_bools)]
struct Flags {
    exit_code: u8,
    flood: Option<u32>,
    huge_line: Option<usize>,
    stdin_byte_count: bool,
    no_eof: bool,
    pty_report: bool,
    pty_echo: bool,
    pty_ready_echo: bool,
    pty_hold_until: Option<PathBuf>,
    pty_corpus: bool,
    pty_ignore_sigterm: bool,
    report_inherited_fds: bool,
    spawn_escaping_descendant: bool,
    spawn_stubborn_descendant: bool,
    spawn_late_descendant: bool,
    spawn_grandchild: Option<PathBuf>,
    exit_when: Option<PathBuf>,
    setsid_sleep: bool,
    ignore_sigterm_sleep: bool,
    report_output_dir: bool,
    write_outbox: Option<u32>,
    propose_missing: bool,
    plant_link: bool,
}

/// Parse the fixture's argv. A value-taking flag consumes the next
/// argument; an unknown flag is a test-setup bug and panics.
fn parse_flags(args: &[String]) -> Flags {
    let mut flags = Flags::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pty-report" => flags.pty_report = true,
            "--pty-echo" => flags.pty_echo = true,
            "--pty-ready-echo" => flags.pty_ready_echo = true,
            "--pty-hold-until" => {
                i += 1;
                flags.pty_hold_until = Some(PathBuf::from(
                    args.get(i).expect("--pty-hold-until requires a path"),
                ));
            }
            "--pty-corpus" => flags.pty_corpus = true,
            "--pty-ignore-sigterm" => flags.pty_ignore_sigterm = true,
            "--report-inherited-fds" => flags.report_inherited_fds = true,
            "--spawn-escaping-descendant" => flags.spawn_escaping_descendant = true,
            "--spawn-stubborn-descendant" => flags.spawn_stubborn_descendant = true,
            "--spawn-late-descendant" => flags.spawn_late_descendant = true,
            "--spawn-grandchild" => {
                i += 1;
                flags.spawn_grandchild = Some(PathBuf::from(
                    args.get(i).expect("--spawn-grandchild requires a path"),
                ));
            }
            "--exit-when" => {
                i += 1;
                flags.exit_when = Some(PathBuf::from(
                    args.get(i).expect("--exit-when requires a path"),
                ));
            }
            "--setsid-sleep" => flags.setsid_sleep = true,
            "--ignore-sigterm-sleep" => flags.ignore_sigterm_sleep = true,
            "--report-output-dir" => flags.report_output_dir = true,
            "--write-outbox" => {
                i += 1;
                flags.write_outbox = Some(
                    args.get(i)
                        .and_then(|value| value.parse().ok())
                        .expect("--write-outbox requires a u32 value"),
                );
            }
            "--propose-missing" => flags.propose_missing = true,
            "--plant-link" => flags.plant_link = true,
            "--exit-code" => {
                i += 1;
                flags.exit_code = args
                    .get(i)
                    .and_then(|value| value.parse().ok())
                    .expect("--exit-code requires a u8 value");
            }
            "--flood" => {
                i += 1;
                flags.flood = Some(
                    args.get(i)
                        .and_then(|value| value.parse().ok())
                        .expect("--flood requires a u32 value"),
                );
            }
            "--huge-line" => {
                i += 1;
                flags.huge_line = Some(
                    args.get(i)
                        .and_then(|value| value.parse().ok())
                        .expect("--huge-line requires a usize value"),
                );
            }
            "--stdin-byte-count" => flags.stdin_byte_count = true,
            "--no-eof" => flags.no_eof = true,
            other => panic!("unknown fake-agent flag: {other}"),
        }
        i += 1;
    }
    flags
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flags = parse_flags(&args);
    let exit_code = flags.exit_code;
    let mut stdout = std::io::stdout();

    if flags.pty_report {
        run_pty_report(&mut stdout);
        return ExitCode::from(exit_code);
    }

    if flags.report_inherited_fds {
        // Must run first: nothing above this counts as this process's own.
        #[cfg(unix)]
        {
            run_report_inherited_fds(&mut stdout);
        }
        #[cfg(not(unix))]
        {
            emit(&mut stdout, "inherited-fds tty=0 other=0 list=");
        }
        return ExitCode::from(exit_code);
    }

    if flags.setsid_sleep {
        run_setsid_sleep(&mut stdout);
        return ExitCode::from(exit_code);
    }

    if flags.ignore_sigterm_sleep {
        run_ignore_sigterm_sleep(&mut stdout);
        return ExitCode::from(exit_code);
    }

    if flags.spawn_late_descendant {
        run_spawn_late_descendant(&mut stdout);
        return ExitCode::from(exit_code);
    }

    if flags.spawn_grandchild.is_some() || flags.exit_when.is_some() {
        run_spawn_grandchild(&mut stdout, &flags);
        return ExitCode::from(exit_code);
    }

    if flags.spawn_escaping_descendant || flags.spawn_stubborn_descendant {
        let mode = if flags.spawn_escaping_descendant {
            "--setsid-sleep"
        } else {
            "--ignore-sigterm-sleep"
        };
        run_spawn_descendant(&mut stdout, mode);
        return ExitCode::from(exit_code);
    }

    if flags.report_output_dir || flags.write_outbox.is_some() || flags.plant_link {
        if flags.report_output_dir {
            run_report_output_dir(&mut stdout);
        }
        if let Some(count) = flags.write_outbox {
            run_write_outbox(&mut stdout, count, flags.propose_missing);
        }
        if flags.plant_link {
            run_plant_link(&mut stdout);
        }
        return ExitCode::from(exit_code);
    }

    if run_line_echo_mode(&flags, &mut stdout) {
        return ExitCode::from(exit_code);
    }

    if flags.pty_corpus {
        stdout
            .write_all(&omnifrons_app::terminal_normalizer::corpus::bytes())
            .expect("stdout must accept the corpus");
        stdout
            .write_all(b"\ncorpus-done\n")
            .expect("stdout must accept the corpus-done line");
        stdout.flush().expect("stdout must flush");
        return ExitCode::from(exit_code);
    }

    if flags.pty_ignore_sigterm {
        #[cfg(unix)]
        omnifrons_supervisor::demo::ignore_sigterm();
        emit(&mut stdout, "ready");
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }

    if flags.stdin_byte_count {
        let mut bytes = Vec::new();
        std::io::stdin()
            .read_to_end(&mut bytes)
            .expect("reading stdin to EOF must succeed");
        emit(&mut stdout, &format!("stdin-byte-count {}", bytes.len()));
        return ExitCode::from(exit_code);
    }

    if let Some(n) = flags.flood {
        for line in 1..=n {
            emit(&mut stdout, &assistant_text_line(&format!("flood {line}")));
        }
        return ExitCode::from(exit_code);
    }

    if let Some(bytes) = flags.huge_line {
        let padding = "x".repeat(bytes);
        emit(&mut stdout, &assistant_text_line(&padding));
        return ExitCode::from(exit_code);
    }

    run_default_sequence(&mut stdout, flags.no_eof);
    ExitCode::from(exit_code)
}

/// The default full `stream-json` sequence: init, one text block per
/// prompt line, one `tool_use` block, a truncated line, a stderr
/// diagnostic, an environment dump, then a result.
fn run_default_sequence(stdout: &mut impl Write, no_eof: bool) {
    let prompt_lines: Vec<String> = if no_eof {
        Vec::new()
    } else {
        let mut input = String::new();
        std::io::stdin()
            .read_to_string(&mut input)
            .expect("reading stdin to EOF must succeed");
        input.lines().map(str::to_string).collect()
    };

    let cwd = std::env::current_dir()
        .map(|path| path.display().to_string())
        .unwrap_or_default();
    emit(
        stdout,
        &format!(
            r#"{{"type":"system","subtype":"init","cwd":{cwd},"model":"fake-model","session_id":"fake-session"}}"#,
            cwd = json_string(&cwd)
        ),
    );

    for line in &prompt_lines {
        emit(stdout, &assistant_text_line(line));
    }

    emit(
        stdout,
        r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"tool-1","name":"write_file","input":{"path":"notes.md"}}]}}"#,
    );

    // Deliberately truncated: no closing brace at all.
    writeln!(stdout, r#"{{"type":"assistant""#).expect("stdout must accept the truncated line");
    stdout.flush().expect("stdout must flush");

    let mut stderr = std::io::stderr();
    writeln!(stderr, "diagnostic: hello").expect("stderr must accept the diagnostic line");
    stderr.flush().expect("stderr must flush");

    let mut env_pairs: Vec<(String, String)> = std::env::vars().collect();
    env_pairs.sort();
    let env_dump = env_pairs
        .into_iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("\n");
    emit(stdout, &assistant_text_line(&env_dump));

    emit(stdout, r#"{"type":"result","subtype":"success"}"#);
}

/// Sleep out this fixture's own bounded lifetime and return, so every
/// descendant-containment mode exits on its own even when nothing ever
/// stops it. Deliberately a single bounded sleep rather than the
/// `loop { sleep }` of `--pty-ignore-sigterm`, which has no bound at all.
fn sleep_out_lifetime() {
    std::thread::sleep(std::time::Duration::from_secs(DESCENDANT_LIFETIME_SECS));
}

/// The line a descendant prints on its own stdout once whatever makes it
/// hard to contain is actually in place, and which its spawning fixture
/// waits for before announcing it. Without this handshake the announcement
/// races the descendant's own start-up: a `--setsid-sleep` descendant that
/// has not yet reached `setsid(2)` is still in the process group, so the
/// group signal reaches it after all and the test proves nothing.
const DESCENDANT_READY_LINE: &str = "descendant-ready";

/// `--setsid-sleep`: leave the process group this fixture was spawned
/// into, the way a real breakaway-attempting descendant does, then sleep.
///
/// `setsid(2)` fails with `EPERM` for a process that is already a process
/// group leader; a descendant spawned by another fixture never is (the
/// supervisor makes the *direct child* the group leader), so this is
/// expected to succeed whenever the mode is used as intended.
fn run_setsid_sleep(stdout: &mut impl Write) {
    #[cfg(unix)]
    nix::unistd::setsid().expect("setsid must succeed for a process that is not a group leader");
    emit(stdout, DESCENDANT_READY_LINE);
    sleep_out_lifetime();
}

/// `--ignore-sigterm-sleep`: stay in the process group, but refuse its
/// `SIGTERM`, so only a direct `SIGKILL` can end this process.
fn run_ignore_sigterm_sleep(stdout: &mut impl Write) {
    #[cfg(unix)]
    omnifrons_supervisor::demo::ignore_sigterm();
    emit(stdout, DESCENDANT_READY_LINE);
    sleep_out_lifetime();
}

/// `--spawn-escaping-descendant` / `--spawn-stubborn-descendant`: spawn
/// this same binary once more in `mode`, print `descendant-pid <pid>`, then
/// sleep out this process's own lifetime.
///
/// The descendant's stdin and stderr are `/dev/null` and its stdout is a
/// fresh pipe this process owns, never this process's own inherited
/// streams: otherwise the descendant would hold the supervisor's stdout
/// pipe open after this process is stopped, which has nothing to do with
/// what these tests measure. That private pipe is dropped as soon as the
/// handshake line has been read, and the descendant never writes again.
///
/// The `descendant-pid` line is printed only *after* the descendant has
/// reported [`DESCENDANT_READY_LINE`] -- so it is a genuine
/// synchronization point (the same role `demo::run`'s `ready` line plays),
/// not merely "the fork returned", which would still race the descendant's
/// own `setsid`/signal-disposition setup.
fn run_spawn_descendant(stdout: &mut impl Write, mode: &str) {
    spawn_descendant(stdout, mode);
    sleep_out_lifetime();
}

/// `--spawn-late-descendant`: spawn a descendant that cannot possibly be in
/// a census taken before the process group was signalled.
///
/// `SIGTERM` is *blocked* rather than ignored, so it becomes pending and
/// `sigwait` can report it: that turns "the group has been signalled" into
/// a synchronization point instead of a timing guess, and is what makes
/// this fixture's ordering deterministic. This process then exits at once,
/// so the direct child is reaped well inside the caller's own deadline.
fn run_spawn_late_descendant(stdout: &mut impl Write) {
    #[cfg(unix)]
    {
        let mut blocked = nix::sys::signal::SigSet::empty();
        blocked.add(nix::sys::signal::Signal::SIGTERM);
        nix::sys::signal::pthread_sigmask(
            nix::sys::signal::SigmaskHow::SIG_BLOCK,
            Some(&blocked),
            None,
        )
        .expect("blocking SIGTERM must succeed");
        emit(stdout, "ready");
        assert_eq!(
            blocked.wait().expect("waiting for SIGTERM must succeed"),
            nix::sys::signal::Signal::SIGTERM
        );
    }
    #[cfg(not(unix))]
    emit(stdout, "ready");
    spawn_descendant(stdout, "--ignore-sigterm-sleep");
}

/// `--spawn-grandchild <pidfile>`: spawn a descendant, record its pid in
/// `pidfile`, then sleep out this process's lifetime -- or, with
/// `exit_when`, only until that path exists, and then return, leaving the
/// descendant running. Without a `pidfile` (`--exit-when` alone) no
/// descendant is spawned at all.
fn run_spawn_grandchild(stdout: &mut impl Write, flags: &Flags) {
    if let Some(pidfile) = flags.spawn_grandchild.as_deref() {
        let pid = spawn_descendant(stdout, "--ignore-sigterm-sleep");
        let staging = pidfile.with_extension("tmp");
        std::fs::write(&staging, pid.to_string()).expect("the pid file must be writable");
        std::fs::rename(&staging, pidfile).expect("the pid file must be renamed into place");
    }
    let Some(path) = flags.exit_when.as_deref() else {
        sleep_out_lifetime();
        return;
    };
    wait_for_path(path);
}

/// Wait until `path` exists, or out this process's lifetime bound.
fn wait_for_path(path: &Path) {
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(DESCENDANT_LIFETIME_SECS);
    while !path.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Spawn this same binary once more in `mode` and announce its pid, once
/// the descendant has reported that it is ready. Returns that pid.
fn spawn_descendant(stdout: &mut impl Write, mode: &str) -> u32 {
    let executable = std::env::current_exe().expect("this fixture must know its own path");
    // Deliberately never waited on: this process is about to be stopped,
    // and whether its descendant outlives it is exactly what the test
    // measures. `DESCENDANT_LIFETIME_SECS` bounds the descendant itself, so
    // nothing here can outlive the test run by more than that.
    #[allow(clippy::zombie_processes)]
    let mut descendant = std::process::Command::new(executable)
        .arg(mode)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawning this fixture's own descendant must succeed");
    let mut handshake = String::new();
    std::io::BufReader::new(
        descendant
            .stdout
            .take()
            .expect("the descendant's stdout was configured as piped"),
    )
    .read_line(&mut handshake)
    .expect("the descendant must report that it is ready");
    assert_eq!(
        handshake.trim_end(),
        DESCENDANT_READY_LINE,
        "the descendant must announce itself with the agreed handshake line"
    );
    let pid = descendant.id();
    emit(stdout, &format!("descendant-pid {pid}"));
    pid
}

/// `--pty-report`: whether each standard stream is a terminal, the three
/// variables the supervisor sets on a PTY child, and every environment key
/// name (never a value).
fn run_pty_report(stdout: &mut impl Write) {
    use std::io::IsTerminal as _;

    emit(
        stdout,
        &format!(
            "isatty stdin={} stdout={} stderr={}",
            std::io::stdin().is_terminal(),
            std::io::stdout().is_terminal(),
            std::io::stderr().is_terminal()
        ),
    );
    for key in ["TERM", "COLUMNS", "LINES"] {
        emit(
            stdout,
            &format!("{key}={}", std::env::var(key).unwrap_or_default()),
        );
    }
    let mut keys: Vec<String> = std::env::vars_os()
        .map(|(key, _value)| key.to_string_lossy().into_owned())
        .collect();
    keys.sort();
    emit(stdout, &format!("env-keys {}", keys.join(" ")));
}

/// Exclusive scan bound; 0, 1, 2 never are (this process's own streams).
#[cfg(unix)]
const REPORTED_FD_BOUND: std::os::fd::RawFd = 256;

/// Which end of a pty `fd` is (Linux: `readlink` on `/proc/self/fd/<fd>`
/// tells a master's multiplexer from a slave's `/dev/pts/<n>`; elsewhere,
/// plain `tty`) -- a leaked master lets its holder type into another
/// launch's terminal.
#[cfg(unix)]
fn pty_end(fd: std::os::fd::RawFd) -> &'static str {
    #[cfg(target_os = "linux")]
    if let Ok(target) = std::fs::read_link(format!("/proc/self/fd/{fd}")) {
        let target = target.to_string_lossy();
        if target.ends_with("/ptmx") {
            return "tty-master";
        }
        if target.starts_with("/dev/pts/") {
            return "tty-slave";
        }
    }
    let _ = fd;
    "tty"
}

/// Which kind a non-tty `fd` is: `memfd` on Linux when `readlink` on
/// `/proc/self/fd/<fd>` names a `memfd_create`d file (`/memfd:<name>
/// (deleted)`, observed by probing one, from the moment it is created);
/// `other` for anything else, and everywhere off Linux. It still counts
/// under `other=`. A sealed launch (`ExecHandle::SealedMemory`) keeps its own
/// memfd open in the child, so one beyond that came from somewhere else.
#[cfg(unix)]
fn other_kind(fd: std::os::fd::RawFd) -> &'static str {
    #[cfg(target_os = "linux")]
    if let Ok(target) = std::fs::read_link(format!("/proc/self/fd/{fd}"))
        && target.to_string_lossy().starts_with("/memfd:")
    {
        return "memfd";
    }
    let _ = fd;
    "other"
}

/// See the header doc comment. `fcntl(F_GETFD)` probes each candidate so a
/// closed slot is never counted by `isatty`.
#[cfg(unix)]
#[allow(unsafe_code)]
fn run_report_inherited_fds(stdout: &mut impl Write) {
    use std::os::fd::BorrowedFd;

    let mut tty = 0u32;
    let mut other = 0u32;
    let mut entries = Vec::new();
    for fd in 3..REPORTED_FD_BOUND {
        // SAFETY: a bare candidate, never one this process owns;
        // `borrow_raw` does no I/O, the borrow is never stored past this
        // iteration, and this process is still single-threaded here.
        let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
        if nix::fcntl::fcntl(borrowed, nix::fcntl::FcntlArg::F_GETFD).is_err() {
            continue;
        }
        let kind = if nix::unistd::isatty(borrowed).unwrap_or(false) {
            tty += 1;
            pty_end(fd)
        } else {
            other += 1;
            other_kind(fd)
        };
        entries.push(format!("{fd}:{kind}"));
    }
    emit(
        stdout,
        &format!(
            "inherited-fds tty={tty} other={other} list={}",
            entries.join(",")
        ),
    );
    // Wait until the master has read that line before exiting: for a pty
    // slave `tcdrain` returns once its output queue is empty (off a pty it
    // fails with `ENOTTY`, ignored). A child that exits the instant it has
    // written can lose the line on macOS -- a supervisor defect tracked on
    // its own, and not what this mode is for.
    let _ = nix::sys::termios::tcdrain(std::io::stdout());
}

/// The declared run subdirectory, or `None` when the key is unset. The
/// value is never printed by any mode: a failure names the key only.
fn declared_output_dir() -> Option<PathBuf> {
    std::env::var_os(OUTPUT_DIR_ENV_KEY).map(PathBuf::from)
}

/// The declared run subdirectory, required by the modes that write into
/// it.
fn required_output_dir() -> PathBuf {
    declared_output_dir()
        .unwrap_or_else(|| panic!("{OUTPUT_DIR_ENV_KEY} must be set for this fake-agent mode"))
}

/// `--report-output-dir`: whether the key is set and names a directory
/// this process can create a file in, then every environment key name
/// (never a value).
fn run_report_output_dir(stdout: &mut impl Write) {
    let declared = declared_output_dir();
    let writable = declared.as_deref().is_some_and(is_writable_directory);
    emit(
        stdout,
        &format!("output-dir set={} writable={writable}", declared.is_some()),
    );
    let mut keys: Vec<String> = std::env::vars_os()
        .map(|(key, _value)| key.to_string_lossy().into_owned())
        .collect();
    keys.sort();
    emit(stdout, &format!("env-keys {}", keys.join(" ")));
}

/// Whether `dir` is a directory a probe file can be created in (and
/// removed from again).
fn is_writable_directory(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let probe = dir.join(".omnifrons-fake-agent-write-probe");
    let created = std::fs::File::create(&probe).is_ok();
    let _ = std::fs::remove_file(&probe);
    created
}

/// The heavy kinds `--write-outbox` cycles through: extension and the
/// leading magic bytes of each.
const HEAVY_KINDS: [(&str, &[u8]); 3] = [
    ("pdf", b"%PDF-1.7\n"),
    ("png", &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
    ("zip", b"PK\x03\x04\x14\x00"),
];

/// `--write-outbox <count>`: the heavy files, the note, the
/// executable-shaped file, then one `artifact.publish` proposal naming
/// every even-indexed heavy file by digest (plus `ghost.pdf` under
/// `--propose-missing`).
fn run_write_outbox(stdout: &mut impl Write, count: u32, propose_missing: bool) {
    let dir = required_output_dir();
    let mut proposed: Vec<(String, [u8; 32])> = Vec::new();
    for index in 0..count {
        let (extension, magic) = HEAVY_KINDS[(index % 3) as usize];
        let name = format!("artifact-{index}.{extension}");
        let mut content = magic.to_vec();
        content.extend_from_slice(format!("omnifrons fake artifact {index}\n").as_bytes());
        std::fs::write(dir.join(&name), &content)
            .unwrap_or_else(|error| panic!("writing {name} into the output dir failed: {error}"));
        if index % 2 == 0 {
            proposed.push((name, sha256::digest(&content)));
        }
    }
    std::fs::write(
        dir.join("notes.md"),
        format!("# Fake agent notes\n\nwrote {count} heavy files\n"),
    )
    .expect("writing notes.md into the output dir must succeed");
    let mut elf = vec![0x7F, b'E', b'L', b'F', 2, 1, 1, 0];
    elf.resize(64, 0);
    std::fs::write(dir.join("tool.bin"), &elf)
        .expect("writing tool.bin into the output dir must succeed");
    if propose_missing {
        proposed.push(("ghost.pdf".to_string(), sha256::digest(b"ghost")));
    }

    let entries = proposed
        .iter()
        .map(|(name, digest)| {
            format!(
                r#"{{"name":{},"sha256":"{}"}}"#,
                json_string(name),
                hex(digest)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    emit(
        stdout,
        &format!(
            r#"{{"type":"assistant","message":{{"role":"assistant","content":[{{"type":"tool_use","id":"tool-publish","name":"artifact.publish","input":{{"entries":[{entries}]}}}}]}}}}"#
        ),
    );
}

/// `--plant-link`: `outside.bin` at the outbox root, then a symbolic link
/// and a hard link to it inside the declared directory.
fn run_plant_link(stdout: &mut impl Write) {
    let dir = required_output_dir();
    let parent = dir
        .parent()
        .expect("the declared output dir must have a parent (the outbox)");
    let outside = parent.join("outside.bin");
    std::fs::write(&outside, b"outside the run subdirectory\n")
        .expect("writing outside.bin at the outbox root must succeed");
    #[cfg(unix)]
    let symlinked = std::os::unix::fs::symlink(&outside, dir.join("escape-link")).is_ok();
    #[cfg(windows)]
    let symlinked = std::os::windows::fs::symlink_file(&outside, dir.join("escape-link")).is_ok();
    #[cfg(not(any(unix, windows)))]
    let symlinked = false;
    if !symlinked {
        emit(stdout, "symlink-skipped");
    }
    std::fs::hard_link(&outside, dir.join("linked.bin"))
        .expect("planting the hard link inside the output dir must succeed");
    emit(stdout, "planted");
}

/// Lowercase hex of a digest.
fn hex(digest: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// A minimal SHA-256 (FIPS 180-4) for this fixture's own small, fixed
/// content, so that `--write-outbox` can name its files by real digest
/// without adding a hashing dependency to this crate (`docs/spike-log.md`
/// § Slice 3's hand-built JSON is the precedent). Never production code:
/// `omnifrons-adapters` hashes with `sha2`, and `tests/outbox_launch.rs`
/// checks this implementation against it; the unit tests below pin the
/// standard's own test vectors.
mod sha256 {
    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];

    const INITIAL: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    /// The SHA-256 digest of `data`.
    pub fn digest(data: &[u8]) -> [u8; 32] {
        let mut state = INITIAL;
        let bit_length = u64::try_from(data.len())
            .expect("a fixture payload fits in u64")
            .wrapping_mul(8);
        let mut message = data.to_vec();
        message.push(0x80);
        while message.len() % 64 != 56 {
            message.push(0);
        }
        message.extend_from_slice(&bit_length.to_be_bytes());
        for block in message.as_chunks::<64>().0 {
            compress(&mut state, block);
        }
        let mut out = [0u8; 32];
        for (chunk, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(state) {
            *chunk = word.to_be_bytes();
        }
        out
    }

    /// One compression round over a 64-byte block. The single-letter
    /// names are FIPS 180-4's own working variables, kept so the loop
    /// reads against the standard.
    #[allow(clippy::many_single_char_names)]
    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (slot, word) in w.iter_mut().zip(block.as_chunks::<4>().0) {
            *slot = u32::from_be_bytes(*word);
        }
        for t in 16..64 {
            let s0 = w[t - 15].rotate_right(7) ^ w[t - 15].rotate_right(18) ^ (w[t - 15] >> 3);
            let s1 = w[t - 2].rotate_right(17) ^ w[t - 2].rotate_right(19) ^ (w[t - 2] >> 10);
            w[t] = w[t - 16]
                .wrapping_add(s0)
                .wrapping_add(w[t - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for (k, word) in K.iter().zip(w) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(*k)
                .wrapping_add(word);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(value);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::digest;

        fn hex(digest: [u8; 32]) -> String {
            crate::hex(&digest)
        }

        /// FIPS 180-4's published SHA-256 test vectors.
        #[test]
        fn matches_the_fips_180_4_vectors() {
            assert_eq!(
                hex(digest(b"")),
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
            );
            assert_eq!(
                hex(digest(b"abc")),
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            );
            assert_eq!(
                hex(digest(
                    b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
                )),
                "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
            );
        }

        /// A payload spanning several blocks, including one whose padding
        /// needs an extra block (a length of exactly 56 bytes modulo 64).
        #[test]
        fn handles_padding_at_the_block_boundary() {
            assert_eq!(
                hex(digest(&[b'a'; 56])),
                "b35439a4ac6f0948b6d6f9e3c6af0f5f590ce20f1bde7090ef7970686ec6738a"
            );
            assert_eq!(
                hex(digest(&vec![b'a'; 1_000_000])),
                "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
            );
        }
    }
}

/// Run whichever of the terminal input modes `flags` selects
/// (`--pty-ready-echo`, `--pty-hold-until`, `--pty-echo`), returning
/// whether one ran. Kept out of `main` so its dispatch stays short.
fn run_line_echo_mode(flags: &Flags, stdout: &mut impl Write) -> bool {
    if flags.pty_ready_echo {
        run_pty_ready_echo(stdout);
    } else if let Some(path) = &flags.pty_hold_until {
        run_pty_hold_until(stdout, path);
    } else if flags.pty_echo {
        run_pty_echo(stdout);
    } else {
        return false;
    }
    true
}

/// `--pty-hold-until <path>`: `ready`, then no read at all until `path`
/// exists or the fixture's lifetime bound passes.
fn run_pty_hold_until(stdout: &mut impl Write, path: &Path) {
    #[cfg(unix)]
    turn_echo_off();
    emit(stdout, "ready");
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(DESCENDANT_LIFETIME_SECS);
    while !path.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// `--pty-echo`: one line read from stdin, printed as `typed: <line>`.
fn run_pty_echo(stdout: &mut impl Write) {
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .expect("reading one line from stdin must succeed");
    let line = line.trim_end_matches(['\r', '\n']);
    emit(stdout, &format!("typed: {line}"));
}

/// `--pty-ready-echo`: `ready`, then one `typed: <line>` per line read
/// until EOF or a read error (the terminal going away), each line's
/// control bytes rendered by [`visible`].
fn run_pty_ready_echo(stdout: &mut impl Write) {
    #[cfg(unix)]
    turn_echo_off();
    emit(stdout, "ready");
    let mut stdin = std::io::stdin().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        match stdin.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        while matches!(line.last(), Some(b'\n' | b'\r')) {
            line.pop();
        }
        emit(stdout, &format!("typed: {}", visible(&line)));
    }
}

/// Clear `ECHO` on this process's stdin terminal; a stdin that is not a
/// terminal is left alone. Everything else in its settings is kept.
#[cfg(unix)]
fn turn_echo_off() {
    use nix::sys::termios::{LocalFlags, SetArg, tcgetattr, tcsetattr};
    let stdin = std::io::stdin();
    if let Ok(mut settings) = tcgetattr(&stdin) {
        settings.local_flags.remove(LocalFlags::ECHO);
        tcsetattr(&stdin, SetArg::TCSANOW, &settings).expect("clearing ECHO must succeed");
    }
}

/// `bytes` as text with every ASCII control character (C0 and DEL)
/// written as the four characters `\xNN`, lowercase hex.
fn visible(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len());
    for character in String::from_utf8_lossy(bytes).chars() {
        if character.is_ascii_control() {
            let _ = write!(text, "\\x{:02x}", u32::from(character));
        } else {
            text.push(character);
        }
    }
    text
}

/// Write `line` followed by a newline, then flush -- every emitted line is
/// visible to a reader immediately, never buffered indefinitely.
fn emit(writer: &mut impl Write, line: &str) {
    writeln!(writer, "{line}").expect("stdout must accept fake-agent output");
    writer.flush().expect("stdout must flush");
}

/// Build one assistant `text`-block `stream-json` line.
fn assistant_text_line(text: &str) -> String {
    format!(
        r#"{{"type":"assistant","message":{{"role":"assistant","content":[{{"type":"text","text":{}}}]}}}}"#,
        json_string(text)
    )
}

/// A minimal JSON string literal (quotes plus escaping), sufficient for
/// this binary's own fixed, self-controlled content -- never a
/// general-purpose JSON writer (this crate has no `serde_json`
/// dependency, deliberately, per `docs/spike-log.md` § Slice 3).
fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
