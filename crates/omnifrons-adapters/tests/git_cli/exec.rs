//! Execution: the located program and its version, and the spawn lock.

use omnifrons_adapters::git_cli::MINIMUM_GIT_VERSION;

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
