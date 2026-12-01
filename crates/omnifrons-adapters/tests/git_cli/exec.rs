//! Execution: the located program and its version, scrubbed stderr, and
//! (Unix) the bounded environment and the deadline that kills the child.

use omnifrons_adapters::git_cli::{GitError, MINIMUM_GIT_VERSION};

use crate::support::Sandbox;

#[test]
fn locate_records_an_absolute_program_and_a_supported_version() {
    let sandbox = Sandbox::new("locate");
    let program = sandbox.cli.program();
    assert!(program.is_absolute(), "{program:?}");
    assert!(program.is_file(), "{program:?}");
    assert!(sandbox.cli.version().at_least(MINIMUM_GIT_VERSION));
    let reported = sandbox.git(&sandbox.home, &["--version"]);
    let version = sandbox.cli.version();
    assert!(
        reported.contains(&format!(
            "{}.{}.{}",
            version.major, version.minor, version.patch
        )),
        "{reported} vs {version}"
    );
}

#[test]
fn stderr_is_scrubbed_before_it_reaches_the_error() {
    let sandbox = Sandbox::new("scrub");
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
    let token = "ghp_0123456789abcdefghijklmnopqrstuvwxyz";
    let remote = format!("{}/missing-{token}", sandbox.path("nowhere").display());
    let error = sandbox
        .cli
        .list_remote_refs(&repo, &remote, &[])
        .expect_err("a missing remote fails");
    let text = format!("{error} {error:?}");
    assert!(!text.contains(token), "token leaked: {text}");
    assert!(text.contains("<redacted>"), "no redaction marker: {text}");
}

#[test]
fn an_argument_that_reads_as_an_option_is_refused() {
    let sandbox = Sandbox::new("option");
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
    let error = sandbox
        .cli
        .list_remote_refs(&repo, "--upload-pack=touch pwned", &[])
        .expect_err("refused");
    assert!(
        matches!(error, GitError::InvalidArgument { .. }),
        "{error:?}"
    );
    assert!(!repo.join("pwned").exists());
}

/// A remote that advertises more refs than a listing may hold (about
/// 26 MB of `ls-remote` output against a 16 MiB limit): the call stops
/// reading, kills Git and refuses with the typed error, rather than
/// buffer everything the remote sends.
#[test]
fn a_remote_listing_over_its_output_limit_is_refused() {
    use std::fmt::Write as _;
    let sandbox = Sandbox::new("big-listing");
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
    let head = sandbox.oid(&repo, "HEAD");
    let bare = sandbox.init_bare("remote.git");
    sandbox.git(&repo, &["push", "-q", bare.to_str().unwrap(), "main"]);
    let mut packed = String::from("# pack-refs with: peeled fully-peeled sorted \n");
    for n in 0..250_000_u32 {
        let _ = writeln!(
            packed,
            "{head} refs/omnifrons/handoffs/agent-1/20261201T103000Z-{n:016x}"
        );
    }
    std::fs::write(bare.join("packed-refs"), packed).expect("packed-refs");

    let error = sandbox
        .cli
        .list_remote_refs(&repo, bare.to_str().unwrap(), &[])
        .expect_err("the listing is over its limit");

    assert!(
        matches!(
            error,
            GitError::OutputTooLarge {
                operation: "ls-remote",
                stream: "stdout",
                ..
            }
        ),
        "{error:?}"
    );
}

#[cfg(unix)]
pub mod unix {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::time::{Duration, Instant};

    use omnifrons_adapters::git_cli::{FIXED_VARIABLES, GitCli, GitError, INHERITED_VARIABLES};

    use crate::support::Sandbox;

    /// An executable shell script at `path`.
    pub fn script(path: &Path, body: &str) {
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).expect("script");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    /// Whether `pid` is a live process: not reaped and, where `/proc`
    /// shows it, not a zombie. A process reaped between the two reads
    /// counts as dead: one whose `/proc` entry is gone is not running.
    fn alive(pid: i32) -> bool {
        if nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_err() {
            return false;
        }
        if cfg!(target_os = "linux") {
            return std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .ok()
                .and_then(|stat| {
                    stat.rsplit_once(") ")
                        .map(|(_, rest)| !rest.starts_with('Z'))
                })
                .unwrap_or(false);
        }
        true
    }

    /// Whether `pid` was seen dead before `within` elapsed: polled, and
    /// the first observation of its death is the answer (a later look
    /// could only see a recycled pid).
    fn dies_within(pid: i32, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        loop {
            if !alive(pid) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_timed_out_call_is_killed_with_everything_it_started() {
        let sandbox =
            Sandbox::with_timeouts("timeout", Duration::from_secs(30), Duration::from_secs(1));
        let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
        let pid_file = sandbox.path("ssh.pid");
        let ssh = sandbox.path("slow-ssh.sh");
        script(
            &ssh,
            &format!("echo $$ > '{}'\nexec sleep 60", pid_file.display()),
        );
        sandbox.git(&repo, &["config", "core.sshCommand", ssh.to_str().unwrap()]);
        let started = Instant::now();
        let error = sandbox
            .cli
            .fetch_ref(
                &repo,
                "ssh://omnifrons.invalid/x.git",
                "refs/heads/main",
                "refs/omnifrons/received/x",
            )
            .expect_err("the fake ssh never answers");
        assert!(
            matches!(
                error,
                GitError::TimedOut {
                    operation: "fetch",
                    ..
                }
            ),
            "{error:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "{:?}",
            started.elapsed()
        );
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .expect("the fake ssh ran")
            .trim()
            .parse()
            .expect("pid");
        assert!(
            dies_within(pid, Duration::from_secs(10)),
            "the ssh child {pid} outlived the timeout"
        );
    }

    /// `git` exits successfully, but a process it started keeps git's
    /// stderr open (an ssh `ControlPersist` master would): the call still
    /// returns git's own result and output, after a short grace rather
    /// than at the deadline, and never as a timeout.
    #[test]
    fn a_call_whose_git_exited_returns_its_result_while_a_descendant_holds_stderr() {
        let sandbox = Sandbox::with_timeouts(
            "pipe-grace",
            Duration::from_secs(30),
            Duration::from_secs(8),
        );
        let bare = sandbox.init_bare("remote.git");
        let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
        sandbox.git(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]);
        sandbox.git(&repo, &["push", "-q", "origin", "main"]);
        let upload_pack = sandbox.path("lingering-upload-pack.sh");
        script(
            &upload_pack,
            "(sleep 30) </dev/null >/dev/null &\nexec git upload-pack \"$@\"",
        );
        sandbox.git(
            &repo,
            &[
                "config",
                "remote.origin.uploadpack",
                upload_pack.to_str().unwrap(),
            ],
        );
        let started = Instant::now();
        let refs = sandbox
            .cli
            .list_remote_refs(&repo, "origin", &["refs/heads/*"])
            .expect("git exited successfully");
        let elapsed = started.elapsed();
        assert_eq!(
            refs.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            ["refs/heads/main"]
        );
        assert!(elapsed < Duration::from_secs(6), "{elapsed:?}");
    }

    #[test]
    fn git_sees_only_the_bounded_environment() {
        let sandbox = Sandbox::new("env");
        let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
        let env_file = sandbox.path("ssh.env");
        let ssh = sandbox.path("env-ssh.sh");
        script(&ssh, &format!("env > '{}'\nexit 1", env_file.display()));
        sandbox.git(&repo, &["config", "core.sshCommand", ssh.to_str().unwrap()]);
        let _ = sandbox
            .cli
            .list_remote_refs(&repo, "ssh://omnifrons.invalid/x.git", &[]);
        let dump = std::fs::read_to_string(&env_file).expect("the fake ssh ran");
        let shell = ["PWD", "OLDPWD", "SHLVL", "_"];
        // macOS adds CoreFoundation's text encoding to the environment of
        // every process it starts, whatever its parent passed.
        let os_injected: &[&str] = if cfg!(target_os = "macos") {
            &["__CF_USER_TEXT_ENCODING"]
        } else {
            &[]
        };
        for line in dump.lines().filter(|line| line.contains('=')) {
            let key = line.split_once('=').unwrap().0;
            let allowed = INHERITED_VARIABLES.contains(&key)
                || FIXED_VARIABLES.iter().any(|(fixed, _)| *fixed == key)
                || key.starts_with("GIT_")
                || shell.contains(&key)
                || os_injected.contains(&key);
            assert!(allowed, "{key} reached git's child:\n{dump}");
        }
        assert!(dump.lines().any(|line| line == "LC_ALL=C"), "{dump}");
        assert!(
            dump.lines().any(|line| line == "GIT_TERMINAL_PROMPT=0"),
            "{dump}"
        );
        let home = format!("HOME={}", sandbox.home.display());
        assert!(dump.lines().any(|line| line == home), "{dump}");
    }

    /// A helper that floods stderr (here 8 MiB through the SSH command,
    /// then it hangs): the call stops at the stderr limit, kills the
    /// process group and refuses with the typed error, long before the
    /// deadline, rather than buffer the flood.
    #[test]
    fn a_helper_flooding_stderr_is_stopped_and_killed() {
        let sandbox = Sandbox::with_timeouts(
            "stderr-flood",
            Duration::from_secs(30),
            Duration::from_secs(10),
        );
        let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
        let pid_file = sandbox.path("flood.pid");
        let ssh = sandbox.path("flood-ssh.sh");
        script(
            &ssh,
            &format!(
                "echo $$ > '{}'\nhead -c 8388608 /dev/zero | tr '\\0' x >&2\nexec sleep 60",
                pid_file.display()
            ),
        );
        sandbox.git(&repo, &["config", "core.sshCommand", ssh.to_str().unwrap()]);
        // No `-G` probe run first (its stderr goes to /dev/null).
        sandbox.git(&repo, &["config", "ssh.variant", "simple"]);
        let started = Instant::now();

        let error = sandbox
            .cli
            .list_remote_refs(&repo, "ssh://omnifrons.invalid/x.git", &[])
            .expect_err("the flood is refused");

        assert!(
            matches!(
                error,
                GitError::OutputTooLarge {
                    operation: "ls-remote",
                    stream: "stderr",
                    ..
                }
            ),
            "{error:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "{:?}",
            started.elapsed()
        );
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .expect("the flooding ssh ran")
            .trim()
            .parse()
            .expect("pid");
        assert!(
            dies_within(pid, Duration::from_secs(10)),
            "the flooding ssh {pid} outlived the refusal"
        );
    }

    /// The environment `cli`'s Git hands its SSH command, one `KEY=value`
    /// per line.
    fn ssh_environment(sandbox: &Sandbox, cli: &GitCli, label: &str) -> String {
        let repo = sandbox.init_repo(label, &[("a.txt", b"a\n")]);
        let env_file = sandbox.path(&format!("{label}.env"));
        let ssh = sandbox.path(&format!("{label}-ssh.sh"));
        script(&ssh, &format!("env > '{}'\nexit 1", env_file.display()));
        sandbox.git(&repo, &["config", "core.sshCommand", ssh.to_str().unwrap()]);
        let _ = cli.list_remote_refs(&repo, "ssh://omnifrons.invalid/x.git", &[]);
        std::fs::read_to_string(&env_file).expect("the fake ssh ran")
    }

    /// A sandbox's adapter skips the machine's system-wide configuration,
    /// so a runner's `/etc/gitconfig` (macOS's `osxkeychain` helper, Git
    /// for Windows' `core.autocrlf`) cannot change a test's result; the
    /// product's adapter, built from the process environment, still reads
    /// it, as Git does.
    #[test]
    fn a_sandbox_adapter_skips_the_system_config_and_the_default_reads_it() {
        let sandbox = Sandbox::new("nosystem");
        let skipping = ssh_environment(&sandbox, &sandbox.cli, "skipping");
        assert!(
            skipping.lines().any(|line| line == "GIT_CONFIG_NOSYSTEM=1"),
            "{skipping}"
        );
        let reading = ssh_environment(&sandbox, &sandbox.cli_reading_system_config(), "reading");
        assert!(
            !reading
                .lines()
                .any(|line| line.starts_with("GIT_CONFIG_NOSYSTEM=")),
            "{reading}"
        );
    }
}

/// A Git call spawns only under the process-wide spawn lock, as every
/// other spawn site in the process does (`omnifrons_app::spawn_lock`).
#[test]
fn a_git_call_waits_for_the_process_spawn_lock() {
    let sandbox = Sandbox::new("spawn-lock");
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
    let held = omnifrons_app::spawn_lock::spawn_lock();
    std::thread::scope(|scope| {
        let (sent, answers) = std::sync::mpsc::channel();
        let (cli, repo) = (&sandbox.cli, &repo);
        scope.spawn(move || {
            let _ = sent.send(cli.repository_facts(repo).is_ok());
        });
        assert!(
            answers
                .recv_timeout(std::time::Duration::from_millis(300))
                .is_err(),
            "git ran while the spawn lock was held"
        );
        drop(held);
        assert_eq!(
            answers.recv_timeout(std::time::Duration::from_secs(30)),
            Ok(true)
        );
    });
}
