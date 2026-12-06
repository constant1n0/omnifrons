//! The state vector of envelope minor 1 (handoff-resume S2, S4, S5): the
//! task text checked for secrets and absolute paths (HTP-001-R18), the
//! runtime plane, and the memory plane carried as `uncertain`.

use omnifrons_domain::handoff::envelope::{Envelope, EnvelopeError, EnvelopeFields};
use omnifrons_domain::handoff::ids::{
    GitObjectId, HandoffId, LogicalAgentId, ManifestDigest, ProjectIdentity,
};
use omnifrons_domain::handoff::vector::{
    AdapterToken, HandoffTask, MemoryPlane, RunOutcome, RuntimePlane, StateVector, TaskError,
};

const ROOT: &str = "1111111111111111111111111111111111111111";
const BASE: &str = "2222222222222222222222222222222222222222";
const COMMIT: &str = "3333333333333333333333333333333333333333";

fn oid(text: &str) -> GitObjectId {
    GitObjectId::parse(text).expect("a valid object id")
}

fn vector(task: Option<&str>, run: RunOutcome) -> StateVector {
    StateVector {
        task: task.map(|text| HandoffTask::new(text).expect("a portable task")),
        runtime: RuntimePlane {
            adapter: AdapterToken::new("claude-code").expect("a valid token"),
            run,
        },
        memory: MemoryPlane::NotObserved,
    }
}

fn fields(vector: Option<StateVector>) -> EnvelopeFields {
    EnvelopeFields {
        handoff: HandoffId::new(1_796_121_000, [0xab; 8]).expect("valid"),
        agent: LogicalAgentId::new("claude-code").expect("valid"),
        project: ProjectIdentity::from_roots([oid(ROOT)]).expect("valid"),
        predecessor: None,
        base: oid(BASE),
        commit: oid(COMMIT),
        manifest: ManifestDigest::from_hex(&"5".repeat(64)).expect("valid"),
        vector,
    }
}

fn rec(key: &str, value: &str) -> String {
    format!("{key}={}:{value}\n", value.len())
}

fn head(schema: &str) -> String {
    rec("schema", schema)
        + &rec("handoff", "20261201T103000Z-abababababababab")
        + &rec("agent", "claude-code")
        + &rec("project", ROOT)
        + &rec("state", "published-unverified")
        + &rec("claim", "manual")
        + &rec("workspace.base", BASE)
        + &rec("workspace.commit", COMMIT)
        + &rec("workspace.manifest", &"5".repeat(64))
}

/// The vector records of a minor-1 envelope, with `replace` swapping one
/// record's value and `drop` leaving one out.
fn vector_records(replace: Option<(&str, &str)>, drop: Option<&str>) -> String {
    [
        ("task", "finish the parser in src/lib.rs"),
        ("runtime.adapter", "claude-code"),
        ("runtime.run", "exited:0"),
        ("memory.state", "uncertain"),
        ("memory.reason", "no-sync-profile"),
    ]
    .into_iter()
    .filter(|(key, _)| Some(*key) != drop)
    .map(|(key, value)| match replace {
        Some((replaced, new)) if replaced == key => rec(key, new),
        _ => rec(key, value),
    })
    .collect()
}

#[test]
fn a_task_keeps_its_trimmed_text_and_allows_line_breaks_and_tabs() {
    let task = HandoffTask::new("  finish the parser\n\tthen run the tests  ").expect("portable");
    assert_eq!(task.as_str(), "finish the parser\n\tthen run the tests");
    assert_eq!(HandoffTask::MAX_BYTES, 2048);
    // Words, not one long run, which the secret scan reads as a token.
    let at_cap = "abcd ".repeat(409) + "abc";
    assert_eq!(at_cap.len(), HandoffTask::MAX_BYTES);
    assert_eq!(
        HandoffTask::new(at_cap.clone())
            .expect("at the cap")
            .as_str(),
        at_cap
    );
}

#[test]
fn a_task_that_is_empty_too_long_or_holds_a_control_character_is_refused() {
    let cases = [
        ("", TaskError::Empty),
        (" \n\t ", TaskError::Empty),
        (&("abcd ".repeat(409) + "abcd"), TaskError::TooLong),
        ("red \u{1b}[31m text", TaskError::ControlCharacter),
        ("a\r\nb", TaskError::ControlCharacter),
        ("nul \0 byte", TaskError::ControlCharacter),
    ];
    for (text, expected) in cases {
        assert_eq!(
            HandoffTask::new(text).map(|task| task.as_str().to_string()),
            Err(expected),
            "task {text:?}"
        );
    }
}

#[test]
fn a_task_holding_secret_shaped_content_is_refused() {
    let token = format!("push with TOKEN=ghp_{}", "a1B2".repeat(9));
    for text in [token.as_str(), "call it with Authorization: Bearer abc.def"] {
        assert_eq!(
            HandoffTask::new(text).map(|task| task.as_str().to_string()),
            Err(TaskError::SecretShaped),
            "task {text:?}"
        );
    }
}

#[test]
fn a_task_naming_an_absolute_path_is_refused() {
    for text in [
        "/home/someone/project needs a fix",
        "edit /etc/hosts first",
        "read ~/notes.md",
        "open C:\\Users\\someone\\x.txt",
        "open d:/work/x.txt",
        "copy from \\\\server\\share",
        "see file:///srv/app/readme",
        "run it with --dir=/srv/app",
        "the tool (/opt/tool) is missing",
        "path \"/var/log\" fills up",
        "run `/usr/bin/env` here",
        // The independent verifier's bypasses of 679be23: a path after
        // `:` or other punctuation, after Unicode whitespace, `~user/`,
        // a device prefix and a non-ASCII first component.
        "cwd:/home/me/proj",
        "edit:/etc/x",
        "a>/etc/x",
        "a+/etc/x",
        "see\u{a0}/etc/passwd",
        "x\u{3000}C:\\Users\\a",
        "x\u{2003}/home/me/a",
        "cat\u{a0}~/x",
        "see ~root/.ssh",
        "\\\\?\\C:\\x",
        "/étc/x",
        // The native review's R3-001: a POSIX path may start with `//`.
        "edit //etc/passwd",
        "see (//srv/share/x)",
    ] {
        assert_eq!(
            HandoffTask::new(text).map(|task| task.as_str().to_string()),
            Err(TaskError::AbsolutePath),
            "task {text:?}"
        );
    }
}

#[test]
fn a_task_with_relative_paths_urls_and_slashes_is_portable() {
    for text in [
        "fix src/main.rs and docs/roadmap.md",
        "compare with https://example.com/a/b",
        "and/or",
        "a / b",
        "1/2 done",
        "keep $HOME/x untouched",
        "write // comments",
        "tilde ~ alone",
        "run ./a/b then ../x",
        "N/A, TCP/IP, w/ care",
        "s/foo/bar/",
        "http://a.com//x and ssh://host/x",
        "C:foo is a drive-relative name",
        "keep %USERPROFILE%\\x",
        "add a //TODO here",
        // A doubled slash with one segment is accepted on purpose: it is
        // indistinguishable from a `//name` comment marker (`//TODO`), and
        // refusing it would refuse those. `//etc/passwd` has a second
        // segment and is refused above.
        "edit //tmp",
        "a //comment",
        "see https://host/a//b",
    ] {
        assert_eq!(
            HandoffTask::new(text).map(|task| task.as_str().to_string()),
            Ok(text.to_string()),
            "task {text:?}"
        );
    }
}

#[test]
fn every_task_error_has_a_stable_token() {
    let tokens = [
        (TaskError::Empty, "empty"),
        (TaskError::TooLong, "too-long"),
        (TaskError::ControlCharacter, "control-character"),
        (TaskError::SecretShaped, "secret-shaped"),
        (TaskError::AbsolutePath, "absolute-path"),
    ];
    for (error, token) in tokens {
        assert_eq!(error.as_str(), token);
    }
}

#[test]
fn a_run_outcome_round_trips_through_its_token() {
    for (outcome, token) in [
        (RunOutcome::NoRun, "none"),
        (RunOutcome::Exited { code: None }, "exited"),
        (RunOutcome::Exited { code: Some(3) }, "exited:3"),
        (RunOutcome::Exited { code: Some(-1) }, "exited:-1"),
        (RunOutcome::Killed, "killed"),
    ] {
        assert_eq!(outcome.as_token(), token);
        assert_eq!(RunOutcome::parse(token), Some(outcome), "token {token}");
    }
    for token in [
        "not-terminal",
        "orphan-risk-uncertain",
        "exited:03",
        "exited:x",
        "",
    ] {
        assert_eq!(RunOutcome::parse(token), None, "token {token}");
    }
}

#[test]
fn an_adapter_token_takes_an_id_this_build_may_not_know() {
    assert_eq!(
        AdapterToken::new("a-future-adapter")
            .expect("syntactically valid")
            .as_str(),
        "a-future-adapter"
    );
    for token in ["", "Upper", "has space", &"a".repeat(65)] {
        assert!(AdapterToken::new(token).is_none(), "token {token:?}");
    }
}

#[test]
fn an_envelope_with_a_vector_encodes_at_minor_1_and_parses_back() {
    let vector = vector(
        Some("finish the parser in src/lib.rs"),
        RunOutcome::Exited { code: Some(0) },
    );
    let envelope = Envelope::new(fields(Some(vector))).expect("valid");
    assert_eq!(envelope.minor(), Envelope::MINOR);
    assert_eq!(Envelope::MINOR, 1);
    let expected = head("omnifrons.handoff-envelope/1.1") + &vector_records(None, None);
    assert_eq!(envelope.encode(), expected);
    assert_eq!(Envelope::parse(&expected).expect("parses"), envelope);
}

#[test]
fn a_vector_without_a_task_leaves_the_task_record_out() {
    let envelope = Envelope::new(fields(Some(vector(None, RunOutcome::NoRun)))).expect("valid");
    let expected = head("omnifrons.handoff-envelope/1.1")
        + &vector_records(Some(("runtime.run", "none")), Some("task"));
    assert_eq!(envelope.encode(), expected);
    let parsed = Envelope::parse(&expected).expect("parses");
    assert_eq!(
        parsed.fields().vector,
        Some(vector(None, RunOutcome::NoRun))
    );
}

#[test]
fn an_envelope_without_a_vector_stays_at_minor_0() {
    let envelope = Envelope::new(fields(None)).expect("valid");
    assert_eq!(envelope.minor(), Envelope::WORKSPACE_ONLY_MINOR);
    assert_eq!(Envelope::WORKSPACE_ONLY_MINOR, 0);
    let text = head("omnifrons.handoff-envelope/1.0");
    assert_eq!(envelope.encode(), text);
    assert_eq!(
        Envelope::parse(&text).expect("parses").fields().vector,
        None
    );
}

#[test]
fn a_minor_1_envelope_missing_a_runtime_or_memory_record_is_refused() {
    for key in [
        "runtime.adapter",
        "runtime.run",
        "memory.state",
        "memory.reason",
    ] {
        let text = head("omnifrons.handoff-envelope/1.1") + &vector_records(None, Some(key));
        assert_eq!(
            Envelope::parse(&text),
            Err(EnvelopeError::MissingField(key)),
            "without {key}"
        );
    }
}

#[test]
fn a_minor_1_envelope_with_an_unproven_run_or_observed_memory_is_refused() {
    for (key, value) in [
        ("runtime.run", "not-terminal"),
        ("runtime.run", "orphan-risk-uncertain"),
        ("runtime.adapter", "Not A Token"),
        ("memory.state", "in-sync"),
        ("memory.reason", "watermark-behind"),
    ] {
        let text =
            head("omnifrons.handoff-envelope/1.1") + &vector_records(Some((key, value)), None);
        assert_eq!(
            Envelope::parse(&text),
            Err(EnvelopeError::InvalidValue(key)),
            "{key}={value}"
        );
    }
}

#[test]
fn a_received_task_is_checked_again() {
    let text = head("omnifrons.handoff-envelope/1.1")
        + &vector_records(Some(("task", "edit /etc/hosts")), None);
    assert_eq!(
        Envelope::parse(&text),
        Err(EnvelopeError::Task(TaskError::AbsolutePath))
    );
    let secret = format!("TOKEN=ghp_{}", "a1B2".repeat(9));
    let text =
        head("omnifrons.handoff-envelope/1.1") + &vector_records(Some(("task", &secret)), None);
    assert_eq!(
        Envelope::parse(&text),
        Err(EnvelopeError::Task(TaskError::SecretShaped))
    );
}

#[test]
fn a_minor_0_envelope_holding_a_vector_record_is_refused() {
    let text = head("omnifrons.handoff-envelope/1.0") + &rec("memory.state", "uncertain");
    assert_eq!(
        Envelope::parse(&text),
        Err(EnvelopeError::InvalidValue("memory.state"))
    );
}

#[test]
fn a_newer_minor_keeps_the_vector_and_its_unknown_records() {
    let text = head("omnifrons.handoff-envelope/1.2")
        + &vector_records(None, None)
        + &rec("runtime.version", "9.9");
    let parsed = Envelope::parse(&text).expect("parses");
    assert_eq!(parsed.minor(), 2);
    assert_eq!(
        parsed.fields().vector,
        Some(vector(
            Some("finish the parser in src/lib.rs"),
            RunOutcome::Exited { code: Some(0) }
        ))
    );
    assert_eq!(
        parsed.extra_fields(),
        [("runtime.version".to_string(), "9.9".to_string())]
    );
    assert_eq!(parsed.encode(), text);
}
