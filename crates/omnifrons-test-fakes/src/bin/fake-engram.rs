//! A fake `engram` for the adapters' `tests/engram_cli.rs`: it reproduces,
//! for exactly the commands `EngramCli` runs, the output shape of Engram
//! 3.7.2 read from its source (`cmd/engram/main.go`):
//!
//! - `version`: `engram <version>\n` on stdout (`main.go:924-926`);
//! - `sync --status [--project <name>]`: `Sync status:` and then the three
//!   count lines on stdout (`main.go:2480-2482`), preceded on stderr by the
//!   update banner when asked to print one (`main.go:948-953`);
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
//! `fail` (stderr `engram: parse manifest: invalid character`, exit 1),
//! `fail-late` (the normal answer on stdout, then exit 1) and `hang` (sleeps
//! for a minute, so a deadline has to end the call).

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
                if self.has("status-garbage") {
                    println!("everything is fine");
                    return ExitCode::SUCCESS;
                }
                let counts = self.value("counts").unwrap_or("0,0,0");
                let mut numbers = counts.split(',');
                let mut next = || numbers.next().unwrap_or("0").trim().to_owned();
                println!("Sync status:");
                println!("  Local chunks:    {}", next());
                println!("  Remote chunks:   {}", next());
                println!("  Pending import:  {}", next());
                ExitCode::SUCCESS
            }
            _ => {
                eprintln!("fake-engram: unknown command");
                ExitCode::from(2)
            }
        }
    }
}
