//! VP-001 outbox agent fixture: a tiny native stream-json agent for the
//! scenarios that need a mediated run whose harness writes files into its
//! declared run subdirectory under the project's outbox and then proposes
//! their publication (VP-S22 first; VP-S26 and the later scenarios add modes;
//! the VP-S23 mode instead writes below the working directory, outside the
//! outbox, and proposes nothing).
//!
//! It is launched by the `stream-json-cli` adapter, whose argv template is
//! empty, so it never receives arguments in a packaged run and its
//! environment is the adapter's declared one plus `OMNIFRONS_OUTPUT_DIR`.
//! The mode therefore comes from a file the procedure writes: the fixture's
//! working directory is the workspace the harness picked, and it reads
//! [`MODE_FILE_NAME`] there. An absent file selects [`Mode::default`]; a
//! present file naming no known mode is an error (exit status 2), never a
//! silent fallback.
//!
//! The VP-S2 corpus mode (`s2-corpus`) writes nothing and proposes
//! nothing: it reads [`CORPUS_FILE_NAME`] beside the mode file (the
//! procedure copies `docs/evidence/VP-001/procedures/vp-s2-corpus.json`
//! there), and emits each case's Markdown as one assistant text message, in
//! the corpus's order, with no other line before, between or after them. A
//! corpus that is missing or cannot be read whole is an error (exit status
//! 2) before anything is printed. Its manifest names the corpus by the
//! SHA-256 of the file's bytes and its case ids.
//!
//! The VP-S15 modes (`s15-flood`, `s15-malformed`, `s15-steady`) write
//! nothing into the outbox and propose nothing either: they stream numbered
//! lines carrying the launch's nonce and keep their own account beside the
//! mode file (see the `s15` module).
//!
//! The run: read the prompt from stdin until it closes, write the mode's
//! files into the directory `OMNIFRONS_OUTPUT_DIR` names, print one text
//! message and one `artifact.publish` proposal naming every file by its
//! SHA-256 (the digest is the claim the shell compares against its own),
//! and exit. Credential-free: nothing here reads a secret or touches the
//! network, and no environment value is printed.
//!
//! `--manifest` prints, as one JSON object, the mode's files with their
//! digests and sizes, so the procedure compares against the fixture's own
//! source of truth instead of a copy of it. Nothing else is read from argv.
//!
//! Not a shell script, for the reason `vp-s6-agent` records: the Linux
//! launch path execs a sealed memfd, so shebang resolution is not something
//! this evidence should rest on.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

mod s15;

/// The file, relative to the working directory (the picked workspace), that
/// selects the mode.
const MODE_FILE_NAME: &str = "vp-outbox-agent.mode";

/// The environment key the shell declares the run subdirectory in.
const OUTPUT_DIR_KEY: &str = "OMNIFRONS_OUTPUT_DIR";

/// The file, relative to the working directory, the VP-S26 report mode writes
/// its report to: the child's own account of what it was launched with. Key
/// names only, never values.
const CHILD_REPORT_FILE_NAME: &str = "vp-s26-child-report.json";

/// The file, relative to the working directory (outside the outbox), the
/// VP-S26 escape mode points its replaced entry at.
const ESCAPE_TARGET_FILE_NAME: &str = "vp-s26-outside-target.pdf";

/// The file, relative to the working directory, the VP-S2 corpus mode reads
/// its cases from.
const CORPUS_FILE_NAME: &str = "vp-s2-corpus.json";

/// The shell's line assembler cap (`LINE_ASSEMBLER_CAP_BYTES`,
/// crates/omnifrons-app/src/harness_adapter.rs): a longer stdout line
/// reaches the panel as truncated raw bytes, not as a message, so a corpus
/// case whose line would not fit is refused here.
const LINE_CAP_BYTES: usize = 64 * 1024;

/// The most prompt bytes read: the prompt is not used, so a bounded drain is
/// enough to let the shell's close of stdin be observed.
const PROMPT_DRAIN_LIMIT: u64 = 1 << 20;

/// What the fixture does in one run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Mode {
    /// VP-S22: a PDF plus one PDF-shaped file per hostile display-name
    /// class (traversal, reserved device name, bidirectional override,
    /// reserved-stem name at the 255-byte cap), all proposed for publication.
    #[default]
    S22Publish,
    /// VP-S26: write nothing into the run subdirectory and propose nothing;
    /// report the launch environment instead (see [`child_report`]).
    S26Report,
    /// VP-S26: one PDF in the run subdirectory, proposed for publication:
    /// the candidate the work-area legs approve.
    S26Publish,
    /// VP-S26: a normal PDF and a second entry that is first written as a
    /// regular file and then replaced by a symbolic link resolving outside
    /// the outbox; both proposed.
    S26Escape,
    /// VP-S25: two small PDFs (`first.pdf`, `second.pdf`) proposed for
    /// publication: the entry published while the provider is unreachable
    /// and the entry the provider refusal is provoked on.
    S25Publish,
    /// VP-S24: one PDF (`heavy.pdf`) proposed for publication, the same
    /// bytes in every run: the entry the kills interrupt and the repeated
    /// publish request names again.
    S24Publish,
    /// VP-S23: five heavy PDFs written below the working directory (the
    /// project root), outside the outbox, and nothing proposed for
    /// publication: the wrong-root cases the scan, the remedies and the swap
    /// legs act on. Nothing is written into `OMNIFRONS_OUTPUT_DIR`.
    S23WrongRoots,
    /// VP-S2: write nothing and propose nothing; emit every case of the
    /// corpus beside the mode file as one assistant text message, in order.
    S2Corpus,
    /// VP-S15: one of the stream-recovery modes (see the `s15` module).
    S15(s15::S15Mode),
}

impl Mode {
    /// The mode's stable name, as the mode file spells it.
    const fn as_str(self) -> &'static str {
        match self {
            Self::S22Publish => "s22-publish",
            Self::S26Report => "s26-report",
            Self::S26Publish => "s26-publish",
            Self::S26Escape => "s26-escape",
            Self::S25Publish => "s25-publish",
            Self::S24Publish => "s24-publish",
            Self::S23WrongRoots => "s23-wrong-roots",
            Self::S2Corpus => "s2-corpus",
            Self::S15(mode) => mode.as_str(),
        }
    }

    /// Whether the run proposes its files for publication: every mode that
    /// writes into the run subdirectory does; the wrong-root mode writes
    /// outside the outbox and the corpus mode writes nothing, so neither
    /// proposes anything.
    const fn proposes(self) -> bool {
        !matches!(self, Self::S23WrongRoots | Self::S2Corpus | Self::S15(_))
    }
}

/// The mode a mode-file's text names, or `None` for any other text.
fn parse_mode(text: &str) -> Option<Mode> {
    match text.trim() {
        "s22-publish" => Some(Mode::S22Publish),
        "s26-report" => Some(Mode::S26Report),
        "s26-publish" => Some(Mode::S26Publish),
        "s26-escape" => Some(Mode::S26Escape),
        "s25-publish" => Some(Mode::S25Publish),
        "s24-publish" => Some(Mode::S24Publish),
        "s23-wrong-roots" => Some(Mode::S23WrongRoots),
        "s2-corpus" => Some(Mode::S2Corpus),
        "s15-flood" => Some(Mode::S15(s15::S15Mode::Flood)),
        "s15-malformed" => Some(Mode::S15(s15::S15Mode::Malformed)),
        "s15-steady" => Some(Mode::S15(s15::S15Mode::Steady)),
        _ => None,
    }
}

/// One file the fixture writes into the run subdirectory.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OutboxFile {
    name: String,
    content: Vec<u8>,
    /// For a replaced entry: where, relative to the working directory, the
    /// content really lives. The entry in the run subdirectory is written as
    /// a regular file first and then replaced by a symbolic link to it.
    link_target: Option<&'static str>,
}

/// A PDF-shaped file: the PDF magic, then a label that makes the bytes (and
/// so the digest) unique to this file.
fn pdf_file(name: &str, label: &str) -> OutboxFile {
    let mut content = b"%PDF-1.7\n".to_vec();
    content.extend_from_slice(format!("% omnifrons vp-outbox-agent: {label}\n").as_bytes());
    OutboxFile {
        name: name.to_string(),
        content,
        link_target: None,
    }
}

/// The files `mode` writes, in the order its proposal names them.
fn plan(mode: Mode) -> Vec<OutboxFile> {
    match mode {
        Mode::S22Publish => vec![
            pdf_file("report.pdf", "report"),
            // A backslash traversal: a legal single file name on Linux that
            // the display-name rule must not let become a path.
            pdf_file("..\\..\\escape.pdf", "traversal"),
            pdf_file("CON.pdf", "reserved-device-name"),
            // U+202E RIGHT-TO-LEFT OVERRIDE inside the name.
            pdf_file("invoice\u{202E}fdp.pdf", "bidi-override"),
            // The length probe: a name at the filesystem's limit (NAME_MAX,
            // 255 bytes) whose stem is reserved, so the sanitizer's `_`
            // prefix must count against the 255-byte display cap
            // (`CON.` + 247 x `l` + `.pdf`).
            pdf_file(
                &format!("CON.{}.pdf", "l".repeat(247)),
                "reserved-stem-at-the-cap",
            ),
        ],
        // Neither writes into the run subdirectory: the report mode writes
        // its report beside the mode file, the corpus mode writes nothing.
        Mode::S26Report | Mode::S2Corpus | Mode::S15(_) => Vec::new(),
        Mode::S26Publish => vec![pdf_file("note.pdf", "s26-note")],
        Mode::S26Escape => vec![
            pdf_file("ok.pdf", "s26-ok"),
            OutboxFile {
                link_target: Some(ESCAPE_TARGET_FILE_NAME),
                ..pdf_file("swapped.pdf", "s26-outside-the-outbox")
            },
        ],
        Mode::S25Publish => vec![
            pdf_file("first.pdf", "s25-first"),
            pdf_file("second.pdf", "s25-second"),
        ],
        Mode::S24Publish => vec![pdf_file("heavy.pdf", "s24-heavy")],
        // Names are project-relative paths (`write_project_files`). The
        // tracked file is the one the scenario stages in Git; the two swap
        // files are replaced between the scan and the remedy; the decoy is
        // what the link swap points at.
        Mode::S23WrongRoots => vec![
            pdf_file("docs/tracked-report.pdf", "s23-tracked"),
            pdf_file("docs/publish-me.pdf", "s23-publish"),
            pdf_file("docs/swap-link.pdf", "s23-swap-link"),
            pdf_file("docs/swap-bytes.pdf", "s23-swap-bytes"),
            pdf_file("docs/decoy.pdf", "s23-decoy"),
        ],
    }
}

/// The VP-S2 corpus as the fixture emits it: the SHA-256 of the file's
/// bytes, and each case's id and stream-json message line, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Corpus {
    sha256: String,
    cases: Vec<(String, String)>,
}

/// Why a corpus text is refused: it is not one, or it cannot fit one line.
const NO_TEXT: &str = "has no Markdown text";
const TOO_LONG: &str = "does not fit one line";

/// A corpus text: a string, or `{repeat, times, before?, after?}` standing
/// for `before + repeat * times + after`. Anything else is [`NO_TEXT`]; a
/// repeat that could not fit one line ([`LINE_CAP_BYTES`]) is [`TOO_LONG`],
/// its size counted before it is built.
fn expand_text(value: &serde_json::Value) -> Result<String, &'static str> {
    if let Some(text) = value.as_str() {
        return Ok(text.to_string());
    }
    let field = |key: &str| value.get(key).ok_or(NO_TEXT);
    let text = |value: &'_ serde_json::Value| value.as_str().map(str::to_string).ok_or(NO_TEXT);
    let part = |key: &str| value.get(key).map_or_else(|| Ok(String::new()), text);
    let repeat = text(field("repeat")?)?;
    let times = field("times")?.as_u64().ok_or(NO_TEXT)?;
    let (before, after) = (part("before")?, part("after")?);
    let times = usize::try_from(times).map_err(|_| TOO_LONG)?;
    repeat
        .len()
        .checked_mul(times)
        .and_then(|bytes| bytes.checked_add(before.len())?.checked_add(after.len()))
        .filter(|&bytes| bytes < LINE_CAP_BYTES)
        .ok_or(TOO_LONG)?;
    Ok(format!("{before}{}{after}", repeat.repeat(times)))
}

/// One assistant text message, as one stream-json line.
fn message_line(text: &str) -> String {
    serde_json::json!({
        "type": "assistant",
        "message": {"role": "assistant", "content": [{"type": "text", "text": text}]},
    })
    .to_string()
}

/// The corpus in `bytes`: a non-empty `cases` array whose every case has a
/// unique, non-empty string `id` and a `markdown` text whose message line
/// fits the shell's line cap. Any other shape is an error naming the first
/// problem, so nothing is emitted from a corpus read in part.
fn parse_corpus(bytes: &[u8]) -> Result<Corpus, String> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| format!("{CORPUS_FILE_NAME} is not JSON"))?;
    let cases = value
        .get("cases")
        .and_then(serde_json::Value::as_array)
        .filter(|cases| !cases.is_empty())
        .ok_or_else(|| format!("{CORPUS_FILE_NAME} has no cases"))?;
    let mut parsed: Vec<(String, String)> = Vec::with_capacity(cases.len());
    for (index, case) in cases.iter().enumerate() {
        let id = case
            .get("id")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| format!("case {index} has no id"))?;
        if parsed.iter().any(|(seen, _)| seen == id) {
            return Err(format!("case {index} repeats an id"));
        }
        let markdown = case
            .get("markdown")
            .ok_or(NO_TEXT)
            .and_then(expand_text)
            .map_err(|reason| format!("case {index} {reason}"))?;
        let line = message_line(&markdown);
        if line.len() >= LINE_CAP_BYTES {
            return Err(format!("case {index} {TOO_LONG}"));
        }
        parsed.push((id.to_string(), line));
    }
    Ok(Corpus {
        sha256: sha256_hex(bytes),
        cases: parsed,
    })
}

/// The corpus beside the mode file in `dir`.
fn corpus_from_dir(dir: &Path) -> Result<Corpus, String> {
    let bytes = std::fs::read(dir.join(CORPUS_FILE_NAME))
        .map_err(|error| format!("{CORPUS_FILE_NAME} unreadable: {}", error.kind()))?;
    parse_corpus(&bytes)
}

/// The `--manifest` document of the corpus mode: no files, and the corpus by
/// digest and case ids.
fn corpus_manifest_json(corpus: &Corpus) -> serde_json::Value {
    let ids: Vec<&str> = corpus.cases.iter().map(|(id, _)| id.as_str()).collect();
    serde_json::json!({
        "mode": Mode::S2Corpus.as_str(),
        "files": [],
        "corpus": {"sha256": corpus.sha256, "cases": ids.len(), "ids": ids},
    })
}

/// Lowercase hex SHA-256 of `bytes`.
fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let digest = Sha256::digest(bytes);
    digest
        .iter()
        .fold(String::with_capacity(64), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

/// The `artifact.publish` proposal line (one stream-json line): every file
/// named by its digest.
fn proposal_line(files: &[OutboxFile]) -> String {
    let entries: Vec<serde_json::Value> = files
        .iter()
        .map(|file| serde_json::json!({"name": file.name, "sha256": sha256_hex(&file.content)}))
        .collect();
    serde_json::json!({
        "type": "assistant",
        "message": {
            "role": "assistant",
            "content": [{
                "type": "tool_use",
                "id": "tool-publish",
                "name": "artifact.publish",
                "input": {"entries": entries},
            }],
        },
    })
    .to_string()
}

/// The `--manifest` document.
fn manifest_json(mode: Mode, files: &[OutboxFile]) -> serde_json::Value {
    let listed: Vec<serde_json::Value> = files
        .iter()
        .map(|file| {
            serde_json::json!({
                "name": file.name,
                "sha256": sha256_hex(&file.content),
                "size": file.content.len(),
                "link": file.link_target.is_some(),
            })
        })
        .collect();
    serde_json::json!({"mode": mode.as_str(), "files": listed})
}

/// The mode the working directory's mode file selects.
fn mode_from_dir(dir: &Path) -> Result<Mode, String> {
    match std::fs::read_to_string(dir.join(MODE_FILE_NAME)) {
        Ok(text) => parse_mode(&text).ok_or_else(|| format!("unknown mode in {MODE_FILE_NAME}")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Mode::default()),
        Err(error) => Err(format!("{MODE_FILE_NAME} unreadable: {error}")),
    }
}

/// The VP-S26 child report: the child's own account of what it was launched
/// with. `env_keys` are names only (the caller never passes a value), sorted
/// so the report is stable; `output_dir` is [`output_dir_facts`]'s answer.
fn child_report(
    mut env_keys: Vec<String>,
    cwd: &Path,
    output_dir: &serde_json::Value,
) -> serde_json::Value {
    env_keys.sort();
    serde_json::json!({
        "envKeys": env_keys,
        "cwd": cwd.to_string_lossy(),
        "outputDir": output_dir,
    })
}

/// What the child can see about the directory `OMNIFRONS_OUTPUT_DIR` names,
/// read without following a link at the path: whether the key is set, the
/// path's parent and last component, whether it exists, is a real directory
/// or a link, its owner-only mode (unix permission bits, octal) and how many
/// entries it already holds. Read by the child, after the shell spawned it,
/// so `exists` and `entries` are the state the shell left before spawn.
fn output_dir_facts(value: Option<&std::ffi::OsStr>) -> serde_json::Value {
    let Some(value) = value else {
        return serde_json::json!({"set": false});
    };
    let path = PathBuf::from(value);
    let mut facts = serde_json::json!({
        "set": true,
        "parent": path.parent().map(|parent| parent.to_string_lossy().into_owned()),
        "name": path.file_name().map(|name| name.to_string_lossy().into_owned()),
        "exists": false,
    });
    let Ok(metadata) = std::fs::symlink_metadata(&path) else {
        return facts;
    };
    facts["exists"] = true.into();
    facts["isSymlink"] = metadata.file_type().is_symlink().into();
    facts["isDir"] = metadata.is_dir().into();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        facts["modeOctal"] = format!("{:o}", metadata.permissions().mode() & 0o777).into();
    }
    if metadata.is_dir() {
        facts["entries"] = std::fs::read_dir(&path).map_or(serde_json::Value::Null, |entries| {
            serde_json::Value::from(entries.count())
        });
    }
    facts
}

/// Writes `files` into `output_dir`. An entry with a `link_target` has its
/// content written at that path under `cwd` (outside the outbox), is first
/// written as a regular file and then replaced by a symbolic link to the
/// outside path: the replacement an escaping harness would make.
fn write_files(cwd: &Path, output_dir: &Path, files: &[OutboxFile]) -> std::io::Result<()> {
    for file in files {
        let entry = output_dir.join(&file.name);
        std::fs::write(&entry, &file.content)?;
        if let Some(target) = file.link_target {
            let outside = cwd.join(target);
            std::fs::write(&outside, &file.content)?;
            std::fs::remove_file(&entry)?;
            symlink_to(&outside, &entry)?;
        }
    }
    Ok(())
}

/// Writes `files` below `cwd` at their project-relative names, creating the
/// directories they sit in: the harness writing into the project, outside
/// the outbox. A name that is absolute or climbs out of `cwd` is refused
/// before anything is written, whichever position it has in `files`.
fn write_project_files(cwd: &Path, files: &[OutboxFile]) -> std::io::Result<()> {
    // Every name is checked before the first write, so a refused name leaves
    // nothing behind.
    for file in files {
        let stays_inside = Path::new(&file.name)
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)));
        if !stays_inside {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "a project file name must stay below the working directory",
            ));
        }
    }
    for file in files {
        let target = cwd.join(&file.name);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&target, &file.content)?;
    }
    Ok(())
}

#[cfg(unix)]
fn symlink_to(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(not(unix))]
fn symlink_to(_target: &Path, _link: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "the escape mode is Linux evidence only",
    ))
}

/// The corpus mode's run: drain the prompt, then one line per case, in
/// order, and nothing else.
fn emit_corpus(corpus: &Corpus) {
    let mut prompt = Vec::new();
    // The prompt is not used; a read error only ends the drain.
    let _ = std::io::stdin()
        .take(PROMPT_DRAIN_LIMIT)
        .read_to_end(&mut prompt);
    let mut stdout = std::io::stdout().lock();
    for (_, line) in &corpus.cases {
        writeln!(stdout, "{line}").expect("stdout must accept the message");
    }
    stdout.flush().expect("stdout must flush");
}

fn fail(message: &str) -> ! {
    eprintln!("vp-outbox-agent: {message}");
    std::process::exit(2);
}

fn main() {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mode = mode_from_dir(&cwd).unwrap_or_else(|message| fail(&message));
    let files = plan(mode);
    let manifest_requested = std::env::args().nth(1).as_deref() == Some("--manifest");
    if mode == Mode::S2Corpus {
        let corpus = corpus_from_dir(&cwd).unwrap_or_else(|message| fail(&message));
        if manifest_requested {
            println!("{}", corpus_manifest_json(&corpus));
        } else {
            emit_corpus(&corpus);
        }
        return;
    }
    if let Mode::S15(mode) = mode {
        if manifest_requested {
            println!("{}", s15::manifest_json(mode));
        } else {
            s15::run(mode, &cwd).unwrap_or_else(|message| fail(&message));
        }
        return;
    }
    if manifest_requested {
        println!("{}", manifest_json(mode, &files));
        return;
    }

    let mut prompt = Vec::new();
    // The prompt is not used; a read error only ends the drain.
    let _ = std::io::stdin()
        .take(PROMPT_DRAIN_LIMIT)
        .read_to_end(&mut prompt);

    if mode == Mode::S26Report {
        let report = child_report(
            std::env::vars_os()
                .map(|(key, _value)| key.to_string_lossy().into_owned())
                .collect(),
            &cwd,
            &output_dir_facts(std::env::var_os(OUTPUT_DIR_KEY).as_deref()),
        );
        std::fs::write(cwd.join(CHILD_REPORT_FILE_NAME), report.to_string())
            .unwrap_or_else(|error| fail(&format!("writing the child report failed: {error}")));
    } else if mode == Mode::S23WrongRoots {
        write_project_files(&cwd, &files)
            .unwrap_or_else(|error| fail(&format!("writing a project file failed: {error}")));
    } else {
        let Some(output_dir) = std::env::var_os(OUTPUT_DIR_KEY).map(PathBuf::from) else {
            fail("OMNIFRONS_OUTPUT_DIR is not set");
        };
        write_files(&cwd, &output_dir, &files)
            .unwrap_or_else(|error| fail(&format!("writing an output file failed: {error}")));
    }

    let mut stdout = std::io::stdout().lock();
    let message = serde_json::json!({
        "type": "assistant",
        "message": {"role": "assistant", "content": [{"type": "text", "text": "vp-outbox-agent: files written"}]},
    });
    writeln!(stdout, "{message}").expect("stdout must accept the message");
    if mode.proposes() && !files.is_empty() {
        writeln!(stdout, "{}", proposal_line(&files)).expect("stdout must accept the proposal");
    }
    stdout.flush().expect("stdout must flush");
}

#[cfg(test)]
mod tests {
    use super::{
        CHILD_REPORT_FILE_NAME, ESCAPE_TARGET_FILE_NAME, MODE_FILE_NAME, Mode, OutboxFile,
        child_report, manifest_json, mode_from_dir, parse_mode, plan, proposal_line, sha256_hex,
        write_files, write_project_files,
    };

    #[test]
    fn the_mode_names_are_closed_and_unknown_names_are_refused() {
        assert_eq!(parse_mode("s22-publish"), Some(Mode::S22Publish));
        assert_eq!(parse_mode(" s22-publish\n"), Some(Mode::S22Publish));
        assert_eq!(parse_mode("nope"), None);
        assert_eq!(parse_mode(""), None);
    }

    #[test]
    fn the_s22_plan_has_a_pdf_and_one_file_per_hostile_name() {
        let files = plan(Mode::S22Publish);
        let names: Vec<&str> = files.iter().map(|file| file.name.as_str()).collect();
        assert!(names.contains(&"report.pdf"));
        assert!(names.contains(&"..\\..\\escape.pdf"), "traversal");
        assert!(names.contains(&"CON.pdf"), "reserved device name");
        assert!(
            names.iter().any(|name| name.contains('\u{202E}')),
            "bidi override"
        );
        assert!(
            names
                .iter()
                .any(|name| name.len() == 255 && name.starts_with("CON.")),
            "longest legal name with a reserved stem"
        );
        for file in &files {
            assert!(
                file.content.starts_with(b"%PDF-"),
                "{} is PDF-shaped",
                file.name
            );
            assert!(
                !file.name.contains('/'),
                "a file name never carries a separator"
            );
            assert!(
                file.name.len() <= 255,
                "a file name fits the filesystem limit"
            );
        }
    }

    #[test]
    fn every_file_has_distinct_content_so_every_digest_is_distinct() {
        let files = plan(Mode::S22Publish);
        let mut digests: Vec<String> = files.iter().map(|file| sha256_hex(&file.content)).collect();
        digests.sort();
        digests.dedup();
        assert_eq!(digests.len(), files.len());
    }

    #[test]
    fn sha256_matches_the_standard_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn the_proposal_is_one_artifact_publish_tool_use_naming_every_file_by_digest() {
        let files = plan(Mode::S22Publish);
        let line = proposal_line(&files);
        assert!(!line.contains('\n'), "one stream-json line");
        let value: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
        assert_eq!(value["type"], "assistant");
        let block = &value["message"]["content"][0];
        assert_eq!(block["type"], "tool_use");
        assert_eq!(block["name"], "artifact.publish");
        let entries = block["input"]["entries"].as_array().expect("entries");
        assert_eq!(entries.len(), files.len());
        for (entry, file) in entries.iter().zip(&files) {
            assert_eq!(entry["name"], file.name.as_str());
            assert_eq!(entry["sha256"], sha256_hex(&file.content).as_str());
        }
    }

    #[test]
    fn the_manifest_lists_each_file_with_its_digest_and_size() {
        let files = plan(Mode::S22Publish);
        let manifest = manifest_json(Mode::S22Publish, &files);
        assert_eq!(manifest["mode"], "s22-publish");
        let listed = manifest["files"].as_array().expect("files");
        assert_eq!(listed.len(), files.len());
        assert_eq!(listed[0]["name"], files[0].name.as_str());
        assert_eq!(listed[0]["sha256"], sha256_hex(&files[0].content).as_str());
        assert_eq!(listed[0]["size"], files[0].content.len());
    }

    /// A scratch directory under the system temp dir, unique to this test,
    /// removed when dropped.
    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("vp-outbox-agent-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("scratch directory");
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn an_absent_mode_file_selects_the_default_mode() {
        let scratch = Scratch::new("absent");
        assert_eq!(mode_from_dir(&scratch.0), Ok(Mode::default()));
    }

    #[test]
    fn a_mode_file_names_the_mode_even_with_surrounding_whitespace() {
        let scratch = Scratch::new("valid");
        std::fs::write(scratch.0.join(MODE_FILE_NAME), "s22-publish\n").expect("write");
        assert_eq!(mode_from_dir(&scratch.0), Ok(Mode::S22Publish));
    }

    #[test]
    fn an_unknown_mode_is_an_error_never_the_default() {
        let scratch = Scratch::new("unknown");
        std::fs::write(scratch.0.join(MODE_FILE_NAME), "no-such-mode\n").expect("write");
        assert!(mode_from_dir(&scratch.0).is_err());
        std::fs::write(scratch.0.join(MODE_FILE_NAME), "").expect("write");
        assert!(
            mode_from_dir(&scratch.0).is_err(),
            "an empty file names no mode"
        );
    }

    #[test]
    fn an_unreadable_mode_file_is_an_error_never_the_default() {
        let scratch = Scratch::new("unreadable");
        // A directory where the file should be: present but not readable as text.
        std::fs::create_dir(scratch.0.join(MODE_FILE_NAME)).expect("mkdir");
        assert!(mode_from_dir(&scratch.0).is_err());
    }

    #[test]
    fn the_s26_mode_names_parse() {
        assert_eq!(parse_mode("s26-report"), Some(Mode::S26Report));
        assert_eq!(parse_mode("s26-publish\n"), Some(Mode::S26Publish));
        assert_eq!(parse_mode("s26-escape"), Some(Mode::S26Escape));
        for mode in [Mode::S26Report, Mode::S26Publish, Mode::S26Escape] {
            assert_eq!(parse_mode(mode.as_str()), Some(mode), "round trip");
        }
    }

    #[test]
    fn the_s2_mode_name_parses_writes_nothing_and_proposes_nothing() {
        assert_eq!(parse_mode("s2-corpus\n"), Some(Mode::S2Corpus));
        assert_eq!(parse_mode(Mode::S2Corpus.as_str()), Some(Mode::S2Corpus));
        assert!(plan(Mode::S2Corpus).is_empty());
        assert!(!Mode::S2Corpus.proposes());
    }

    #[test]
    fn a_corpus_text_is_a_string_or_a_bounded_repeat() {
        use super::{NO_TEXT, TOO_LONG, expand_text};
        assert_eq!(expand_text(&serde_json::json!("a")), Ok("a".to_string()));
        assert_eq!(
            expand_text(&serde_json::json!({"repeat": "ab", "times": 2, "after": "!"})),
            Ok("abab!".to_string())
        );
        for malformed in [
            serde_json::json!(3),
            serde_json::json!({"repeat": "a", "times": -1}),
            serde_json::json!({"repeat": "a", "times": 1, "after": 3}),
        ] {
            assert_eq!(expand_text(&malformed), Err(NO_TEXT), "{malformed}");
        }
        // Refused by its size, counted before anything is allocated.
        let long = "x".repeat(1_000);
        for times in [66, u64::MAX] {
            assert_eq!(
                expand_text(&serde_json::json!({"repeat": long, "times": times})),
                Err(TOO_LONG)
            );
        }
        let error = |markdown: &str| {
            super::parse_corpus(format!(r#"{{"cases": [{{"id": "a"{markdown}}}]}}"#).as_bytes())
                .unwrap_err()
        };
        assert_eq!(error(""), "case 0 has no Markdown text");
        assert_eq!(
            error(r#", "markdown": {"repeat": "x", "times": 70000}"#),
            "case 0 does not fit one line"
        );
    }

    #[test]
    fn the_s25_mode_writes_two_distinct_pdfs_for_the_provider_legs() {
        assert_eq!(parse_mode("s25-publish\n"), Some(Mode::S25Publish));
        assert_eq!(
            parse_mode(Mode::S25Publish.as_str()),
            Some(Mode::S25Publish)
        );
        let files = plan(Mode::S25Publish);
        assert_eq!(files.len(), 2, "the first entry and the second entry");
        assert_eq!(files[0].name, "first.pdf");
        assert_eq!(files[1].name, "second.pdf");
        for file in &files {
            assert!(file.content.starts_with(b"%PDF-"));
            assert!(file.link_target.is_none());
        }
        assert_ne!(
            sha256_hex(&files[0].content),
            sha256_hex(&files[1].content),
            "two entries, two digests"
        );
    }

    #[test]
    fn the_s24_mode_writes_one_pdf_for_the_interruption_legs() {
        assert_eq!(parse_mode("s24-publish\n"), Some(Mode::S24Publish));
        assert_eq!(
            parse_mode(Mode::S24Publish.as_str()),
            Some(Mode::S24Publish)
        );
        let files = plan(Mode::S24Publish);
        assert_eq!(files.len(), 1, "one heavy entry");
        assert_eq!(files[0].name, "heavy.pdf");
        assert!(files[0].content.starts_with(b"%PDF-"));
        assert!(files[0].link_target.is_none());
        assert_eq!(
            plan(Mode::S24Publish)[0].content,
            files[0].content,
            "a second run writes the same bytes: the repeated request is the same publication"
        );
    }

    #[test]
    fn the_s26_plans_match_their_legs() {
        assert!(
            plan(Mode::S26Report).is_empty(),
            "the report mode proposes nothing"
        );
        let publish = plan(Mode::S26Publish);
        assert_eq!(publish.len(), 1);
        assert!(publish[0].content.starts_with(b"%PDF-"));
        assert!(publish[0].link_target.is_none());
        let escape = plan(Mode::S26Escape);
        assert_eq!(escape.len(), 2);
        assert!(
            escape[0].link_target.is_none(),
            "the control entry is a regular file"
        );
        assert_eq!(escape[1].link_target, Some(ESCAPE_TARGET_FILE_NAME));
        assert_ne!(
            sha256_hex(&escape[0].content),
            sha256_hex(&escape[1].content),
            "the escaped bytes differ from the control's"
        );
    }

    #[test]
    fn the_child_report_carries_key_names_the_cwd_and_the_output_facts_and_no_values() {
        let keys = vec![
            "PATH".to_string(),
            "OMNIFRONS_OUTPUT_DIR".to_string(),
            "HOME".to_string(),
        ];
        let report = child_report(
            keys,
            std::path::Path::new("/work/space"),
            &serde_json::json!({"set": true}),
        );
        assert_eq!(
            report["envKeys"],
            serde_json::json!(["HOME", "OMNIFRONS_OUTPUT_DIR", "PATH"])
        );
        assert_eq!(report["cwd"], "/work/space");
        assert_eq!(report["outputDir"]["set"], true);
        let text = report.to_string();
        assert!(!text.contains("secret"), "no value text is ever added");
    }

    #[cfg(unix)]
    #[test]
    fn the_output_dir_facts_read_mode_kind_and_entries_without_following_a_link() {
        use super::output_dir_facts;
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = Scratch::new("facts");
        let outbox = scratch.0.join("outbox");
        std::fs::create_dir(&outbox).expect("outbox");
        let run = outbox.join("run-1-000000001-1");
        std::fs::create_dir(&run).expect("run dir");
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).expect("chmod");
        let facts = output_dir_facts(Some(run.as_os_str()));
        assert_eq!(facts["set"], true);
        assert_eq!(facts["exists"], true);
        assert_eq!(facts["isDir"], true);
        assert_eq!(facts["isSymlink"], false);
        assert_eq!(facts["modeOctal"], "700");
        assert_eq!(facts["name"], "run-1-000000001-1");
        assert_eq!(facts["parent"], outbox.to_str().expect("utf-8"));
        assert_eq!(facts["entries"], 0);

        std::fs::write(run.join("a"), b"x").expect("entry");
        assert_eq!(output_dir_facts(Some(run.as_os_str()))["entries"], 1);

        let link = outbox.join("run-link");
        std::os::unix::fs::symlink(&run, &link).expect("symlink");
        let linked = output_dir_facts(Some(link.as_os_str()));
        assert_eq!(
            linked["isSymlink"], true,
            "a link is reported as a link, never followed"
        );
        assert_eq!(linked["isDir"], false);

        let missing = output_dir_facts(Some(outbox.join("absent").as_os_str()));
        assert_eq!(missing["set"], true);
        assert_eq!(missing["exists"], false);
        assert_eq!(output_dir_facts(None)["set"], false);
    }

    #[cfg(unix)]
    #[test]
    fn the_escape_plan_replaces_an_entry_with_a_link_that_resolves_outside_the_outbox() {
        let scratch = Scratch::new("escape");
        let workspace = scratch.0.join("ws");
        let run = workspace.join(".omnifrons").join("outbox").join("run-1");
        std::fs::create_dir_all(&run).expect("run dir");
        let files = plan(Mode::S26Escape);
        write_files(&workspace, &run, &files).expect("write");

        let ok = std::fs::symlink_metadata(run.join("ok.pdf")).expect("ok.pdf");
        assert!(
            ok.file_type().is_file(),
            "the control entry stays a regular file"
        );
        let swapped = std::fs::symlink_metadata(run.join("swapped.pdf")).expect("swapped.pdf");
        assert!(
            swapped.file_type().is_symlink(),
            "the entry was replaced by a link"
        );
        let resolved = std::fs::canonicalize(run.join("swapped.pdf")).expect("resolves");
        let outbox =
            std::fs::canonicalize(workspace.join(".omnifrons").join("outbox")).expect("outbox");
        assert!(
            !resolved.starts_with(&outbox),
            "the link resolves outside the outbox"
        );
        assert_eq!(
            resolved,
            std::fs::canonicalize(workspace.join(ESCAPE_TARGET_FILE_NAME)).expect("target")
        );
        let bytes = std::fs::read(&resolved).expect("target bytes");
        assert_eq!(
            sha256_hex(&bytes),
            sha256_hex(&files[1].content),
            "the proposal's digest names the outside bytes"
        );
    }

    #[test]
    fn a_plain_plan_writes_regular_files_into_the_run_directory_only() {
        let scratch = Scratch::new("plain");
        let workspace = scratch.0.join("ws");
        let run = workspace.join("run-1");
        std::fs::create_dir_all(&run).expect("run dir");
        let files = plan(Mode::S26Publish);
        write_files(&workspace, &run, &files).expect("write");
        assert_eq!(
            std::fs::read(run.join("note.pdf")).expect("note"),
            files[0].content
        );
        assert!(!workspace.join(ESCAPE_TARGET_FILE_NAME).exists());
        assert!(!workspace.join(CHILD_REPORT_FILE_NAME).exists());
    }

    #[test]
    fn the_manifest_marks_a_replaced_entry_as_a_link() {
        let files = plan(Mode::S26Escape);
        let manifest = manifest_json(Mode::S26Escape, &files);
        assert_eq!(manifest["mode"], "s26-escape");
        let listed = manifest["files"].as_array().expect("files");
        assert_eq!(listed[0]["link"], false);
        assert_eq!(listed[1]["link"], true);
        assert_eq!(listed[1]["sha256"], sha256_hex(&files[1].content).as_str());
    }

    #[test]
    fn the_s23_mode_writes_heavy_files_into_the_project_not_the_outbox() {
        assert_eq!(parse_mode("s23-wrong-roots\n"), Some(Mode::S23WrongRoots));
        assert_eq!(
            parse_mode(Mode::S23WrongRoots.as_str()),
            Some(Mode::S23WrongRoots)
        );
        let files = plan(Mode::S23WrongRoots);
        let names: Vec<&str> = files.iter().map(|file| file.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "docs/tracked-report.pdf",
                "docs/publish-me.pdf",
                "docs/swap-link.pdf",
                "docs/swap-bytes.pdf",
                "docs/decoy.pdf",
            ]
        );
        let mut digests: Vec<String> = files.iter().map(|file| sha256_hex(&file.content)).collect();
        digests.sort();
        digests.dedup();
        assert_eq!(digests.len(), files.len(), "every digest is distinct");
        for file in &files {
            assert!(file.content.starts_with(b"%PDF-"), "{} is a PDF", file.name);
            assert!(file.link_target.is_none());
        }
        assert!(
            !Mode::S23WrongRoots.proposes(),
            "nothing is proposed for publication"
        );
        for mode in [Mode::S22Publish, Mode::S24Publish, Mode::S26Escape] {
            assert!(mode.proposes(), "the other modes keep proposing");
        }
    }

    #[test]
    fn project_files_are_written_below_the_working_directory_with_their_directories() {
        let scratch = Scratch::new("s23-write");
        let files = plan(Mode::S23WrongRoots);
        write_project_files(&scratch.0, &files).expect("write");
        for file in &files {
            let written = std::fs::read(scratch.0.join(&file.name)).expect("read back");
            assert_eq!(written, file.content, "{}", file.name);
        }
        assert!(
            !scratch.0.join(".omnifrons").exists(),
            "nothing is written into the outbox"
        );
    }

    #[test]
    fn a_project_file_name_that_leaves_the_working_directory_is_refused() {
        let scratch = Scratch::new("s23-escape");
        let escaping = vec![OutboxFile {
            name: "../outside.pdf".to_string(),
            content: b"%PDF-1.7\n".to_vec(),
            link_target: None,
        }];
        assert!(write_project_files(&scratch.0, &escaping).is_err());
        assert!(
            !scratch
                .0
                .parent()
                .expect("parent")
                .join("outside.pdf")
                .exists()
        );
    }

    #[test]
    fn an_escaping_name_after_a_valid_one_refuses_before_the_first_write() {
        let scratch = Scratch::new("s23-validate-first");
        let files = vec![
            OutboxFile {
                name: "docs/first.pdf".to_string(),
                content: b"%PDF-1.7\n".to_vec(),
                link_target: None,
            },
            OutboxFile {
                name: "../outside.pdf".to_string(),
                content: b"%PDF-1.7\n".to_vec(),
                link_target: None,
            },
        ];
        assert!(write_project_files(&scratch.0, &files).is_err());
        assert!(
            !scratch.0.join("docs").exists(),
            "nothing is written when any name is refused"
        );
    }
}
