//! A fake `proton-drive` for the adapters' `tests/proton_drive_cli.rs`: it
//! reproduces, for exactly the commands `ProtonDriveCliBlobStore` runs, the contract of the
//! official CLI read from ProtonDriveApps/sdk at commit
//! f62d64338074b566cd5a3d1710a24fa38afacdd6 (tag cs/v0.34.0, `cli/src`):
//!
//! - `filesystem list <path> [-t file|folder]`: a streamed JSON array
//!   (`[\n`, items joined by `,\n`, `\n]\n`) of node entities, with
//!   `name: {ok, value}`, `type`, and `activeRevision.claimedSize`;
//! - `filesystem upload <local> <parent> [-f s] [-d s] [-t]`: one summary
//!   line `{transferredItems, transferredBytes, skippedItems, failedItems,
//!   failures}`; the remote name is the local basename; identical bytes
//!   already there are skipped; a failed item prints the summary and exits 1
//!   (`N item(s) failed to upload` on stderr);
//! - `filesystem download <path> <localFolder> [-f s] [-d s]`: the same summary,
//!   writing `<localFolder>/<basename>`;
//! - `filesystem create-folder <parent> <name>`: one JSON object, not
//!   recursive;
//! - `filesystem trash <path>`: a streamed array of `{uid, ok}` results.
//!
//! Errors are plain-text stderr with exit 1 (`You need to login first`,
//! `Node not found: <name>`); a command that would prompt (an upload or a
//! download with no conflict strategy) exits 3 here so a test notices; an
//! unknown option (`-v` included) exits 1; no arguments exits 4 (the real
//! binary would start a REPL).
//!
//! The "remote" is a directory under `$PROTON_DRIVE_CACHE_DIR/fake/` (the one
//! pinned variable a test controls through the scrubbed environment):
//! `remote/` is `/my-files`, `trash/` receives trashed nodes, `mode` lists
//! failure modes (one per line: `logged-out`, `network-error`, `hang`,
//! `flood`, `partial-upload-failure`, `upload-login-failure`, `size-mismatch`,
//! `noisy-list`, `trash-fails`, `grow-download`; read once, when the call starts), `calls.jsonl` records every call's argv and
//! the environment the process saw, and a call that finds another one running
//! writes `overlap` (the serialization check).

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use serde_json::{Value, json};

/// A failed command: its exit code and its stderr line.
struct Failure {
    code: u8,
    message: String,
}

type Outcome = Result<(), Failure>;

fn fail(code: u8, message: impl Into<String>) -> Failure {
    Failure {
        code,
        message: message.into(),
    }
}

fn not_found(name: &str) -> Failure {
    fail(1, format!("Node not found: {name}"))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cache) = std::env::var_os("PROTON_DRIVE_CACHE_DIR") else {
        eprintln!("fake-proton-drive: the cache directory is not pinned");
        return ExitCode::from(5);
    };
    let fake = Fake::new(Path::new(&cache));
    fake.record(&args);
    match fake.run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure { code, message }) => {
            eprintln!("{message}");
            ExitCode::from(code)
        }
    }
}

struct Fake {
    dir: PathBuf,
    /// The failure modes as they stood when the call started, before it
    /// recorded itself: a test that reacts to the record and then changes the
    /// mode file cannot change what this call does.
    modes: Vec<String>,
}

/// Parsed arguments after `filesystem <command>`.
struct Parsed {
    positional: Vec<String>,
    values: BTreeMap<String, String>,
    flags: Vec<String>,
}

impl Parsed {
    fn json(&self) -> bool {
        self.flags.iter().any(|flag| flag == "--json")
    }
}

impl Fake {
    fn new(cache: &Path) -> Self {
        let dir = cache.join("fake");
        let _ = fs::create_dir_all(dir.join("remote"));
        let modes = fs::read_to_string(dir.join("mode"))
            .unwrap_or_default()
            .lines()
            .map(|line| line.trim().to_owned())
            .filter(|line| !line.is_empty())
            .collect();
        Self { dir, modes }
    }

    fn modes(&self) -> Vec<String> {
        self.modes.clone()
    }

    fn has(&self, mode: &str) -> bool {
        self.modes().iter().any(|candidate| candidate == mode)
    }

    /// Append one line with this call's argv and the environment it saw.
    fn record(&self, args: &[String]) {
        let environment: BTreeMap<String, String> = std::env::vars().collect();
        // One write per record, newline included: a reader polling the log
        // while this call runs sees the whole line or none of it, never the
        // pieces a formatted write would issue one by one.
        let line = format!("{}\n", json!({ "argv": args, "env": environment }));
        if let Ok(mut file) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join("calls.jsonl"))
        {
            let _ = file.write_all(line.as_bytes());
        }
    }

    /// The remote tree's root, `/my-files`.
    fn remote(&self) -> PathBuf {
        self.dir.join("remote")
    }

    /// The local path of a `/my-files/...` remote path; the error names the
    /// first missing segment, as the CLI does.
    fn resolve(&self, remote: &str) -> Result<PathBuf, Failure> {
        let mut parts = remote.split('/').filter(|part| !part.is_empty());
        if parts.next() != Some("my-files") {
            return Err(fail(1, format!("Path \"{remote}\" is not supported")));
        }
        let mut path = self.remote();
        for part in parts {
            path.push(part);
            if !path.exists() {
                return Err(not_found(part));
            }
        }
        Ok(path)
    }
}

/// The running marker: a second call that finds it already there is an
/// overlap, which the serialization test looks for.
struct Busy(PathBuf);

impl Busy {
    fn enter(dir: &Path) -> Self {
        let marker = dir.join("busy");
        let created = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&marker);
        if created.is_err() {
            let _ = fs::write(dir.join("overlap"), b"1");
        }
        // Long enough for a second, concurrent call to collide with this one.
        std::thread::sleep(Duration::from_millis(60));
        Self(marker)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn parse(rest: &[String], flags: &[&str], values: &[&str]) -> Result<Parsed, Failure> {
    let mut parsed = Parsed {
        positional: Vec::new(),
        values: BTreeMap::new(),
        flags: Vec::new(),
    };
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        if arg == "--json" || flags.contains(&arg.as_str()) {
            parsed.flags.push(arg.clone());
        } else if values.contains(&arg.as_str()) {
            let Some(value) = iter.next() else {
                return Err(fail(1, format!("Option '{arg}' requires a value")));
            };
            parsed.values.insert(arg.clone(), value.clone());
        } else if arg.starts_with('-') && arg.len() > 1 {
            return Err(fail(1, format!("Unknown option '{arg}'")));
        } else {
            parsed.positional.push(arg.clone());
        }
    }
    Ok(parsed)
}

/// Print `items` the way the CLI streams an array in JSON mode.
fn print_stream(items: &[Value]) {
    let body: Vec<String> = items.iter().map(Value::to_string).collect();
    print!("[\n{}\n]\n", body.join(",\n"));
}

fn basename(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned()
}

fn summary(transferred: (u64, u64), skipped: u64, failures: &[Value]) -> Value {
    json!({
        "transferredItems": transferred.0,
        "transferredBytes": transferred.1,
        "skippedItems": skipped,
        "failedItems": failures.len(),
        "failures": failures,
    })
}

impl Fake {
    fn run(&self, args: &[String]) -> Outcome {
        if args.is_empty() {
            // The real binary starts a REPL waiting on a terminal.
            return Err(fail(4, "no arguments: the REPL would start"));
        }
        if self.has("hang") {
            std::thread::sleep(Duration::from_secs(60));
        }
        if self.has("flood") {
            let chunk = vec![b'x'; 256 * 1024];
            let mut out = std::io::stdout().lock();
            for _ in 0..8 {
                if out.write_all(&chunk).is_err() {
                    break;
                }
            }
            return Ok(());
        }
        if self.has("logged-out") {
            return Err(fail(1, "You need to login first"));
        }
        if self.has("network-error") {
            return Err(fail(1, "Network request failed"));
        }
        let _busy = Busy::enter(&self.dir);
        if args.len() < 2 || args[0] != "filesystem" {
            return Err(fail(1, format!("Command not found: {}", args.join(" "))));
        }
        let rest = &args[2..];
        match args[1].as_str() {
            "list" => self.list(&parse(rest, &[], &["-t"])?),
            "upload" => self.upload(&parse(rest, &["-t"], &["-f", "-d"])?),
            "download" => self.download(&parse(rest, &[], &["-f", "-d"])?),
            "create-folder" => self.create_folder(&parse(rest, &[], &[])?),
            "trash" => self.trash(&parse(rest, &[], &[])?),
            other => Err(fail(1, format!("Command not found: filesystem {other}"))),
        }
    }

    fn node(&self, path: &Path) -> Value {
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let mut node = json!({
            "uid": format!("uid-{name}"),
            "name": { "ok": true, "value": name },
            "type": if path.is_dir() { "folder" } else { "file" },
        });
        if path.is_file() {
            let mut size = fs::metadata(path).map_or(0, |m| m.len());
            if self.has("size-mismatch") {
                size += 1;
            }
            node["activeRevision"] = json!({
                "claimedSize": size,
                "claimedDigests": { "sha1": "0000000000000000000000000000000000000000" },
                "sha1Verified": false,
            });
        }
        node
    }
}

impl Fake {
    fn list(&self, parsed: &Parsed) -> Outcome {
        let [remote] = parsed.positional.as_slice() else {
            return Err(fail(1, "Exactly one path is required"));
        };
        let folder = self.resolve(remote)?;
        if !folder.is_dir() {
            return Err(fail(1, "The path is not a folder"));
        }
        let mut entries: Vec<PathBuf> = fs::read_dir(&folder)
            .map_err(|_| fail(1, "The folder could not be read"))?
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .collect();
        entries.sort();
        let wanted = parsed.values.get("-t");
        let mut items: Vec<Value> = Vec::new();
        for mode in self.modes() {
            // `noisy-list:<name>:<size>`: a folder with that name and an
            // entry whose name cannot be decrypted but which has that size.
            let mut parts = mode.split(':');
            if let (Some("noisy-list"), Some(name), Some(size)) =
                (parts.next(), parts.next(), parts.next())
            {
                items.push(json!({
                    "uid": "uid-noise-folder",
                    "name": { "ok": true, "value": name },
                    "type": "folder",
                }));
                items.push(json!({
                    "uid": "uid-noise-name",
                    "name": { "ok": false, "error": { "name": "DecryptionError", "message": "x" } },
                    "type": "file",
                    "activeRevision": { "claimedSize": size.parse::<u64>().unwrap_or(0) },
                }));
            }
        }
        for path in &entries {
            let node = self.node(path);
            if wanted.is_none_or(|kind| node["type"] == kind.as_str()) {
                items.push(node);
            }
        }
        if parsed.json() {
            print_stream(&items);
        } else {
            for item in &items {
                println!("{}", item["name"]["value"]);
            }
        }
        Ok(())
    }

    fn upload(&self, parsed: &Parsed) -> Outcome {
        let [local, parent] = parsed.positional.as_slice() else {
            return Err(fail(1, "One local source and a remote parent are required"));
        };
        if !parsed.values.contains_key("-f") {
            // The real CLI would prompt for the conflict strategy.
            return Err(fail(3, "a conflict strategy is required: -f"));
        }
        let parent_path = self.resolve(parent)?;
        if !parent_path.is_dir() {
            return Err(fail(1, "The parent is not a folder"));
        }
        let name = basename(local);
        let bytes = fs::read(local).map_err(|_| fail(1, "The local source could not be read"))?;
        for (mode, text) in [
            (
                "partial-upload-failure",
                "ValidationError: Insufficient storage",
            ),
            (
                "upload-login-failure",
                "AuthRequiredError: You need to login first",
            ),
        ] {
            if self.has(mode) {
                let failure = json!({ "name": name, "error": text });
                println!("{}", summary((0, 0), 0, &[failure]));
                return Err(fail(1, "1 item(s) failed to upload"));
            }
        }
        let destination = parent_path.join(&name);
        let report =
            if destination.is_file() && fs::read(&destination).ok().as_deref() == Some(&bytes) {
                summary((0, 0), 1, &[])
            } else {
                fs::write(&destination, &bytes).map_err(|_| fail(1, "The upload failed"))?;
                summary((1, bytes.len() as u64), 0, &[])
            };
        println!("{report}");
        Ok(())
    }

    fn download(&self, parsed: &Parsed) -> Outcome {
        let [remote, folder] = parsed.positional.as_slice() else {
            return Err(fail(1, "One remote path and a local folder are required"));
        };
        let source = self.resolve(remote)?;
        let bytes = fs::read(&source).map_err(|_| fail(1, "The node is not a file"))?;
        fs::create_dir_all(folder).map_err(|_| fail(1, "The local folder could not be created"))?;
        let destination = Path::new(folder).join(basename(remote));
        if destination.exists() {
            if parsed.values.get("-f").map(String::as_str) != Some("remove") {
                return Err(fail(3, "a conflict strategy is required: -f"));
            }
            let _ = fs::remove_file(&destination);
        }
        if self.has("grow-download") {
            return self.grow(&destination);
        }
        fs::write(&destination, &bytes).map_err(|_| fail(1, "The download failed"))?;
        println!("{}", summary((1, bytes.len() as u64), 0, &[]));
        Ok(())
    }

    /// `grow-download`: the object is larger than its listing claims. It
    /// keeps writing 64 KiB chunks to `destination` (about 1.5 s in all) and
    /// only a download that runs to the end leaves the `grow-finished`
    /// marker, so a test sees whether the call was cut off.
    fn grow(&self, destination: &Path) -> Outcome {
        let mut file = fs::File::create(destination).map_err(|_| fail(1, "The download failed"))?;
        let chunk = vec![b'x'; 64 * 1024];
        for _ in 0..300 {
            file.write_all(&chunk)
                .map_err(|_| fail(1, "The download failed"))?;
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = fs::write(self.dir.join("grow-finished"), b"1");
        println!("{}", summary((1, 300 * 64 * 1024), 0, &[]));
        Ok(())
    }

    fn create_folder(&self, parsed: &Parsed) -> Outcome {
        let [parent, name] = parsed.positional.as_slice() else {
            return Err(fail(1, "A parent path and a name are required"));
        };
        let parent_path = self.resolve(parent)?;
        let created = parent_path.join(name);
        if created.exists() {
            return Err(fail(1, "A node with that name already exists"));
        }
        fs::create_dir(&created).map_err(|_| fail(1, "The folder could not be created"))?;
        println!("{}", self.node(&created));
        Ok(())
    }

    fn trash(&self, parsed: &Parsed) -> Outcome {
        if parsed.positional.is_empty() {
            return Err(fail(1, "At least one path is required"));
        }
        let mut results = Vec::new();
        for (index, remote) in parsed.positional.iter().enumerate() {
            let path = self.resolve(remote)?;
            let uid = format!("uid-{}", basename(remote));
            if self.has("trash-fails") {
                results.push(json!({ "uid": uid, "ok": false, "error": { "message": "denied" } }));
                continue;
            }
            let trash = self.dir.join("trash");
            let _ = fs::create_dir_all(&trash);
            fs::rename(
                &path,
                trash.join(format!(
                    "{}-{index}-{}",
                    std::process::id(),
                    basename(remote)
                )),
            )
            .map_err(|_| fail(1, "The node could not be trashed"))?;
            results.push(json!({ "uid": uid, "ok": true }));
        }
        print_stream(&results);
        Ok(())
    }
}
