//! A fake `engram` for the adapters' `tests/engram_cli.rs`: it reproduces,
//! for exactly the commands `EngramCli` runs, the output shape of Engram
//! 3.7.2 read from its source (`cmd/engram/main.go`):
//!
//! - `version`: `engram <version>\n` on stdout (`main.go:924-926`);
//! - `sync --status [--project <name>]`: `Sync status:` and then the three
//!   count lines on stdout (`main.go:2480-2482`), preceded on stderr by the
//!   update banner when asked to print one (`main.go:948-953`);
//! - `sync --project <name>` (export): prints the `Exporting memories ...`
//!   banner and then `Created chunk <id>` plus its detail lines
//!   (`main.go:2535-2576`), after writing the chunk file and appending its
//!   entry to `.engram/manifest.json` under the working directory, as
//!   Engram does; or `Nothing new to sync for project "<name>" — all
//!   memories already exported.`, leaving the repository as it is;
//! - any other command exits 2.
//!
//! The "data directory" is `$ENGRAM_DATA_DIR`, as for the real binary. Under
//! it, `fake/mode` lists behaviours (one per line, read once when the call
//! starts) and `fake/calls.jsonl` records every call: its argv, the
//! environment the process saw, and its working directory.
//!
//! Modes: `version=<x.y.z>` (default `3.7.2`), `counts=<local>,<remote>,
//! <pending>` (default `0,0,0`), `banner` (an update banner on stderr),
//! `version-garbage` and `status-garbage` (output no parser accepts, exit 0),
//! `export-id=<8 hex>` (the chunk the next export creates, default
//! `a1b2c3d4`), `nothing-new` (an export has nothing to write),
//! `export-garbage` (an export prints something no parser accepts, exit 0),
//! `export-write-garbage` (an export writes its chunk and manifest entry,
//! then prints something no parser accepts, exit 0),
//! `export-write-hang` (an export writes its chunk and manifest entry, then
//! sleeps for a minute, so a deadline kills it after it wrote),
//! `fail` (stderr `engram: parse manifest: invalid character`, exit 1),
//! `fail-late` (the normal answer on stdout, then exit 1), `hang` (sleeps
//! for a minute, so a deadline has to end the call), `concurrent=<8 hex>`
//! (another export appends that chunk to the manifest while this one runs,
//! after this one's own write), `concurrent-first` (with `concurrent`, the
//! other write lands before this one's) and `concurrent-lost` (with
//! `concurrent`, the other export wrote last from a manifest read before
//! this one's write, so this one's entry is gone), `import-count=<n>` (an
//! import answers `Imported <n> new chunk(s) from .engram/` and leaves a
//! marker, `fake/imported`), `import-fail` (an import fails as Engram does on
//! an unparseable manifest, exit 1), `import-garbage` (an import answers
//! something no parser accepts, exit 0), `import-hang` (an import sleeps for
//! a minute), `import-delay-ms=<n>` (an import waits that long before it
//! answers), `status-fail-after-import` (once an import left its marker,
//! the status fails, exit 1) and `import-clears-pending` (once an import left its marker,
//! the status reports nothing pending). Any other import answers `No new
//! chunks to import.`.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use serde_json::json;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(data) = std::env::var_os("ENGRAM_DATA_DIR") else {
        eprintln!("fake-engram: ENGRAM_DATA_DIR is not set");
        return ExitCode::from(5);
    };
    let fake = Fake::new(Path::new(&data));
    fake.record(&args);
    fake.run(&args)
}

struct Fake {
    dir: PathBuf,
    /// The modes as they stood when the call started.
    modes: Vec<String>,
}

impl Fake {
    fn new(data: &Path) -> Self {
        let dir = data.join("fake");
        let _ = fs::create_dir_all(&dir);
        let modes = fs::read_to_string(dir.join("mode"))
            .unwrap_or_default()
            .lines()
            .map(|line| line.trim().to_owned())
            .filter(|line| !line.is_empty())
            .collect();
        Self { dir, modes }
    }

    /// The value of the mode `name=<value>`, when present.
    fn value(&self, name: &str) -> Option<&str> {
        self.modes.iter().find_map(|mode| {
            mode.strip_prefix(name)
                .and_then(|rest| rest.strip_prefix('='))
        })
    }

    fn has(&self, mode: &str) -> bool {
        self.modes.iter().any(|candidate| candidate == mode)
    }

    /// Append one line with this call's argv, environment and working
    /// directory. One write per record, newline included, so a reader sees
    /// the whole line or none of it.
    fn record(&self, args: &[String]) {
        let environment: BTreeMap<String, String> = std::env::vars().collect();
        let cwd = std::env::current_dir()
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        let line = format!(
            "{}\n",
            json!({ "argv": args, "env": environment, "cwd": cwd })
        );
        if let Ok(mut file) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join("calls.jsonl"))
        {
            let _ = file.write_all(line.as_bytes());
        }
    }

    fn run(&self, args: &[String]) -> ExitCode {
        if self.has("hang") {
            std::thread::sleep(Duration::from_mins(1));
        }
        if self.has("banner") {
            eprintln!("Update available: engram 3.8.0 (current 3.7.2)\n");
        }
        if self.has("fail") {
            eprintln!("engram: parse manifest: invalid character");
            return ExitCode::from(1);
        }
        if self.has("fail-late") {
            // A complete, well-formed answer, then a failing exit status.
            let _ = self.answer(args);
            return ExitCode::from(1);
        }
        self.answer(args)
    }

    /// The answer to `args`, printed on stdout, and its exit status.
    fn answer(&self, args: &[String]) -> ExitCode {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match args.as_slice() {
            ["version"] => {
                if self.has("version-garbage") {
                    println!("engram, the memory tool");
                } else {
                    println!("engram {}", self.value("version").unwrap_or("3.7.2"));
                }
                ExitCode::SUCCESS
            }
            ["sync", "--status", "--project", name] if !name.is_empty() => {
                if self.has("status-fail-after-import") && self.dir.join("imported").exists() {
                    eprintln!("engram: open store: database is locked");
                    return ExitCode::from(1);
                }
                if self.has("status-garbage") {
                    println!("everything is fine");
                    return ExitCode::SUCCESS;
                }
                let counts = self.value("counts").unwrap_or("0,0,0");
                let mut numbers = counts.split(',');
                let mut next = || numbers.next().unwrap_or("0").trim().to_owned();
                let (local, remote, pending) = (next(), next(), next());
                let imported = self.dir.join("imported").exists();
                let pending = if self.has("import-clears-pending") && imported {
                    "0".to_owned()
                } else {
                    pending
                };
                println!("Sync status:");
                println!("  Local chunks:    {local}");
                println!("  Remote chunks:   {remote}");
                println!("  Pending import:  {pending}");
                ExitCode::SUCCESS
            }
            ["sync", "--import", "--project", name] if !name.is_empty() => self.import(),
            ["sync", "--project", name] if !name.is_empty() => self.export(name),
            _ => {
                eprintln!("fake-engram: unknown command");
                ExitCode::from(2)
            }
        }
    }

    /// Write this export's chunk `id` and, when `other` is set, another
    /// export's chunk in the order the modes ask for.
    fn write_with_another(&self, id: &str, other: Option<&str>) -> Result<(), String> {
        let Some(other) = other else {
            return write_chunk(id);
        };
        if self.has("concurrent-first") {
            write_chunk(other)?;
            write_chunk(id)?;
        } else {
            write_chunk(id)?;
            write_chunk(other)?;
        }
        // The other export wrote last from a manifest read before this
        // one's entry was appended.
        if self.has("concurrent-lost") {
            drop_chunk(id)?;
        }
        Ok(())
    }

    /// An import: the answer of `engram sync --import`, as Engram 3.7.2
    /// prints it (`cmd/engram/main.go`, `cmdSync`).
    fn import(&self) -> ExitCode {
        if self.has("import-hang") {
            std::thread::sleep(Duration::from_mins(1));
            return ExitCode::SUCCESS;
        }
        if let Some(delay) = self.value("import-delay-ms").and_then(|ms| ms.parse().ok()) {
            std::thread::sleep(Duration::from_millis(delay));
        }
        if self.has("import-fail") {
            eprintln!(
                "engram: parse manifest: invalid character '<' looking for beginning of value"
            );
            return ExitCode::from(1);
        }
        if self.has("import-garbage") {
            println!("imported, probably");
            return ExitCode::SUCCESS;
        }
        if let Some(count) = self.value("import-count") {
            if let Err(error) = fs::write(self.dir.join("imported"), count) {
                eprintln!("engram: {error}");
                return ExitCode::from(1);
            }
            println!("Imported {count} new chunk(s) from .engram/");
            println!("  Sessions:     1");
            println!("  Observations: 2");
            println!("  Prompts:      0");
            return ExitCode::SUCCESS;
        }
        println!("No new chunks to import.");
        ExitCode::SUCCESS
    }

    /// An export: the answer of `engram sync --project <name>` and, for a
    /// new chunk, its file and manifest entry under `./.engram`.
    fn export(&self, name: &str) -> ExitCode {
        if self.has("export-garbage") {
            println!("exported, probably");
            return ExitCode::SUCCESS;
        }
        if self.has("export-write-hang") {
            let id = self.value("export-id").unwrap_or("a1b2c3d4");
            if let Err(error) = write_chunk(id) {
                eprintln!("fake-engram: {error}");
                return ExitCode::from(1);
            }
            std::thread::sleep(Duration::from_mins(1));
            return ExitCode::SUCCESS;
        }
        if self.has("export-write-garbage") {
            let id = self.value("export-id").unwrap_or("a1b2c3d4");
            if let Err(error) = write_chunk(id) {
                eprintln!("fake-engram: {error}");
                return ExitCode::from(1);
            }
            println!("exported, probably");
            return ExitCode::SUCCESS;
        }
        println!("Exporting memories for project {name:?}...");
        println!(
            "Prompts excluded from Git sync (use --include-prompts to intentionally share them)."
        );
        let other = self.value("concurrent");
        if self.has("nothing-new") {
            if let Some(other) = other
                && let Err(error) = write_chunk(other)
            {
                eprintln!("fake-engram: {error}");
                return ExitCode::from(1);
            }
            println!(
                "Nothing new to sync for project {name:?} \u{2014} all memories already exported."
            );
            return ExitCode::SUCCESS;
        }
        let id = self.value("export-id").unwrap_or("a1b2c3d4");
        if let Err(error) = self.write_with_another(id, other) {
            eprintln!("fake-engram: {error}");
            return ExitCode::from(1);
        }
        println!("Created chunk {id}");
        println!("  Sessions:     1");
        println!("  Observations: 2");
        println!("  Prompts:      0");
        ExitCode::SUCCESS
    }
}

/// Remove `id`'s entry from `./.engram/manifest.json`, as a write from a
/// manifest read before `id` was appended does.
fn drop_chunk(id: &str) -> Result<(), String> {
    let path = Path::new(".engram").join("manifest.json");
    let bytes = fs::read(&path).map_err(|error| error.to_string())?;
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    manifest["chunks"]
        .as_array_mut()
        .ok_or("the manifest has no chunks")?
        .retain(|chunk| chunk["id"] != id);
    let text = serde_json::to_string_pretty(&manifest).map_err(|error| error.to_string())?;
    fs::write(&path, text).map_err(|error| error.to_string())
}

/// Write `./.engram/chunks/<id>.jsonl.gz` and append `id` to
/// `./.engram/manifest.json`, which is created when absent. A chunk already
/// in the manifest is not added twice, as in Engram.
fn write_chunk(id: &str) -> Result<(), String> {
    let dir = Path::new(".engram");
    fs::create_dir_all(dir.join("chunks")).map_err(|error| error.to_string())?;
    fs::write(dir.join("chunks").join(format!("{id}.jsonl.gz")), id)
        .map_err(|error| error.to_string())?;
    let path = dir.join("manifest.json");
    let mut manifest: serde_json::Value = match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| error.to_string())?,
        Err(_) => json!({ "version": 1, "chunks": [] }),
    };
    let chunks = manifest["chunks"]
        .as_array_mut()
        .ok_or("the manifest has no chunks")?;
    if !chunks.iter().any(|chunk| chunk["id"] == id) {
        chunks.push(json!({
            "id": id,
            "created_by": "fake",
            "created_at": "2026-12-20T00:00:00Z",
            "sessions": 1,
            "memories": 2,
            "prompts": 0,
        }));
    }
    let text = serde_json::to_string_pretty(&manifest).map_err(|error| error.to_string())?;
    fs::write(&path, text).map_err(|error| error.to_string())
}
