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

#[cfg(unix)]
pub mod unix {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::time::{Duration, Instant};

    use omnifrons_adapters::git_cli::{FIXED_VARIABLES, GitError, INHERITED_VARIABLES};

    use crate::support::Sandbox;

    /// An executable shell script at `path`.
    pub fn script(path: &Path, body: &str) {
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).expect("script");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    fn alive(pid: i32) -> bool {
        let running = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok();
        let zombie = std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| {
                stat.rsplit_once(") ")
                    .map(|(_, rest)| rest.starts_with('Z'))
            })
            .unwrap_or(false);
        running && !zombie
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
        let deadline = Instant::now() + Duration::from_secs(5);
        while alive(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!alive(pid), "the ssh child {pid} outlived the timeout");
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
        for line in dump.lines().filter(|line| line.contains('=')) {
            let key = line.split_once('=').unwrap().0;
            let allowed = INHERITED_VARIABLES.contains(&key)
                || FIXED_VARIABLES.iter().any(|(fixed, _)| *fixed == key)
                || key.starts_with("GIT_")
                || shell.contains(&key);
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
