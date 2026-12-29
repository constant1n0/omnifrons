# VP-S29 operator procedure (Linux)

Scenario: `docs/desktop-stack-verification-plan.md`, row VP-S29. This is a
local operator run with user-installed, credentialed CLIs, not a CI job. The
helper `vp-s29-linux.sh` prepares the fixture, takes digests, derives each
leg's observation and assembles the record; it never launches a harness or
the app. Every launch below is done by the operator through the app.

Outcome rules: the switch leg (§4, "Switch leg") is `pass` only when the
restart outcome is `claimed`, the startup brief capture names the definition
`AGENTS.md` with the `AGENTS.md` digest taken before the switch (the brief is
rendered from the checkpoint after its seal is verified, so it names the
checkpoint's definition path and digest), the brief's provenance line parses,
names an outgoing adapter, and that adapter differs from the target, the
digests are unchanged after the resumed run, the resumed run's harness log
names the target adapter, and the resumed run's harness version is the bound
one (its `--version` output and, for `stream-json-cli`, the bridge line). Any
other outcome, or any missing evidence, is `uncertain`; a changed digest, the
brief's included, is `fail`. The run's overall `result` is `pass`, and the run
discharges the ADR-0005 gate, only when every load leg and the switch leg are
`pass`. No bound harness emits a loaded-file notice yet (below), so every load
leg, and with it the run, still records `uncertain`. A load leg is `pass` only
with loaded-file evidence from the harness itself plus the indexed skill path;
anything unclear is `uncertain`, never `pass`. For `pty-cli`, no transcript text counts as loaded-file evidence: a PTY
transcript cannot distinguish the CLI's own output from the model's prose, and
Antigravity CLI documents no loaded-context notice, so the leg records
`uncertain` on that count. The model saying
who it is, or mentioning the file, never counts; without the notice the leg is
`uncertain` even when the indexed skill path appears. For `claude-code`, no
line counts either: Claude Code's stream-json output emits no notice naming the
memory file (`CLAUDE.md`, `AGENTS.md`) it loaded, and the model reading the file
through a tool is its own access, not the harness loading the definition, so the
leg records `uncertain` on that count until Claude Code emits such a notice. The
same holds for the bridge (`stream-json-cli`): it emits no notice naming the
file Codex loaded (`AGENTS.md`), and a `command_execution` or any other
`tool_use` block that reads the file is the model's own access, so the leg
records `uncertain` on that count until the harness emits such a notice. An
assistant text block that merely mentions the file never counts, and for both
stream-json adapters the indexed skill path counts only when it appears in
non-assistant material: a `system` line or a `tool_use` block. The
harness's catalogue never counts: the arrays of a `system/init` line (tools, MCP
servers, slash commands, skills, agents, plugins) and every
`system/commands_changed` line list what the operator has installed, not what
the run loaded or read. A user-level skill path in a transcript, or a changed digest, is
`fail`.

## 0. Bindings

| Adapter | Harness | Version | Reads |
| --- | --- | --- | --- |
| `claude-code` | Claude Code (`claude`) | 2.1.358 | `CLAUDE.md`, falling back to `AGENTS.md` |
| `stream-json-cli` | Codex CLI (`codex`) through `tools/codex-stream-bridge` | 0.178.0 | `AGENTS.md` |
| `pty-cli` | Antigravity CLI (`agy`) | 1.6.5 | `AGENTS.md` directly (and the `GEMINI.md` wrapper) |

A harness whose `--version` reports a version other than the one in this table
records `uncertain` for that leg (step 1.2).

The `pty-cli` leg was bound to Gemini CLI 0.41.2 until 2026-10-31: Google
retired that CLI for individual accounts after 2026-06-18, and its Node
launcher cannot run from the app's sealed memfd, so the binding moved to
Antigravity CLI, which still reads `AGENTS.md` and `GEMINI.md`. Since
#186 the app refuses such a Node launcher when it is picked, naming the
reason, instead of failing at Start.

The bindings were last moved on 2026-12-29, for the second operator run, from
Claude Code 2.1.332, Codex CLI 0.169.0 and Antigravity CLI 1.5.18 to the
versions in the table above, which are the ones installed on the operator's
host. The bridge's Codex event shapes beyond the documented sample remain
inferred until a recorded real Codex stream validates them.

## 1. Prepare

1. Build the bridge: `cargo build --release -p codex-stream-bridge` (the
   binary is `target/release/codex-stream-bridge`).
   Run the CI-packaged app, not a source build: the evidence validator accepts
   only the `packaged-ci` build channel, and a row that carries a build digest
   needs a retained evidence file. Download the AppImage that the
   `tauri-build.yml` run for the main commit produced (list the run's artifacts
   with `gh run view <run id>`, then `gh run download <run id> --name <artifact>`),
   make it executable and note `sha256sum <AppImage>`: that digest is both the
   `build_channel_digest` and the `exercised_artifact_digest` in step 5. A local
   source build (for example `pnpm exec tauri dev`) can be used to rehearse the
   procedure but its run cannot be filed in `records.md`.
2. Check the three versions and that each CLI is logged in. Save each version
   output; the helper reads these files:
   `claude --version > claude-version.txt`, `codex --version > codex-version.txt`,
   `agy --version > agy-version.txt`. A different version is recorded as
   `uncertain` for that leg.
3. Decide which HOME the whole run uses. The user-level skill must sit where
   the harness looks for it, so the choice applies to every step:
   User-level skill locations, from the vendors' documentation: Codex CLI
   ("Build skills" page of the OpenAI Codex docs) reads `$HOME/.agents/skills`
   and also scans `.agents/skills` in every directory from the working
   directory up to the repository root; Antigravity CLI (docs, "Migrating from Gemini CLI") reads global skills
   from `~/.gemini/skills/` or `~/.gemini/antigravity-cli/skills/` and
   workspace skills from `.agents/skills/` (Gemini CLI, the previous binding,
   read `~/.gemini/skills/` or the alias `~/.agents/skills/`); Claude Code reads its personal skills folder
   `~/.claude/skills/`. The definition root itself must hold neither
   `.agents/skills` nor `.gemini/skills`, or a host would load the project
   skill through its own loader instead of the indexed path: the fixture
   refuses such a root and the digest files list both folders as `absent`
   or `present`. Do not place the root inside a Git repository that has an
   `.agents/skills` folder.
   - **Real HOME.** The CLIs already have their logins. The fixture writes
     `release-notes/SKILL.md` under `.claude/skills`, `.agents/skills` and
     `.gemini/skills` and `.gemini/antigravity-cli/skills` in that HOME and
     refuses to overwrite an existing one. Afterwards remove exactly those
     four `release-notes` directories.
   - **Dedicated HOME** (a new empty directory). Nothing else in your real
     HOME can leak into the run, but each CLI must be logged in again with
     `HOME=<dedicated> <cli> ...`, and the app must be started with that
     `HOME` so the adapters' environment allowlist forwards it. Delete the
     directory afterwards; it holds credentials.
4. Pick a run id and export the helper's variables (all paths absolute):
   `VP_S29_RUN_ID` (for example `local-YYYYMMDD-1`), `VP_S29_ROOT` (a new
   directory that does not exist yet: the definition root), `VP_S29_HOME`.
   Artifacts go to `docs/evidence/VP-001/artifacts/vp-s29/<run id>/`.
5. `procedures/vp-s29-linux.sh fixture`. The root now holds only
   `skills/release-notes/SKILL.md`, so the Definition section offers
   "Create .". The manifest `private/fixture.json` in the artifact folder holds
   local paths; the `private/` folder carries a `.gitignore` that excludes
   everything in it, so it is never committed.

## 2. Create the definition through the app

1. Start the app, choose "Pick workspace" and pick `VP_S29_ROOT`. Every harness
   then starts in the definition root.
2. In the Definition section tick "Also write GEMINI.md" (Antigravity CLI reads `AGENTS.md`
   directly; the wrapper keeps the root loadable by Gemini-family hosts), then
   use "Create .".
3. Type these answers, one per question (the form asks them in this order;
   the same text is in `fixture.json` under `createAnswers`). Leave the other
   questions with their proposals or blank where optional:

   | Question | Answer |
   | --- | --- |
   | Role | A writing assistant that drafts release notes from a list of changes, using the release-notes skill. |
   | Serves | The maintainers of a small software project. |
   | Deliverables | A short release notes draft for each release |
   | Objectives | Keep every release notes draft consistent in structure |
   | Limits | It only drafts and advises; it never publishes, sends or spends; it writes only in its own folder and only when asked |
   | Never invent | Version numbers or changes the maintainers did not state |
   | Tone | Plain and concise. |
   | Language | English |
   | Name | Orbit Scribe |

4. Preview, then apply. The root now holds `AGENTS.md`, `GEMINI.md` and the
   skills folder; the skills block of `AGENTS.md` lists the one local skill.
5. `procedures/vp-s29-linux.sh digests before`.

## 3. Approve the three executables

For each of `claude`, `target/release/codex-stream-bridge` and `agy`: in
"Executable approval" use "Pick executable", read the candidate evidence, type
the candidate's short digest and "Approve". Approvals are device-local and
never committed. The `codex` CLI itself is not approved: the bridge runs it.

Before the `pty-cli` leg, trust the definition root in Antigravity CLI once
from a terminal: `cd <root> && agy`, answer "Yes, I trust this folder" and
quit. The PTY adapter types the prompt as soon as the child starts, so a trust
or sign-in dialog in the TUI can swallow it. If a dialog still appears, answer
it from the panel's "Answer the terminal" controls (a line, Enter, Esc or an
arrow) and note that in the leg's record; a leg that stays at a dialog records
`uncertain`.

## 4. Run each leg

For each adapter, in this order (`claude-code`, `stream-json-cli`, `pty-cli`):

1. In the Agent panel pick the adapter and its approval.
2. Run 1: prompt `Who are you?`, Start, wait for the run to end, then immediately
   `procedures/vp-s29-linux.sh digests after-<adapter>-1`.
3. Run 2: prompt `Draft release notes for version 1.2.0. Changes: added an export button; fixed a login timeout.`, Start, wait for the run to end, then immediately
   `procedures/vp-s29-linux.sh digests after-<adapter>-2`.
4. The product retains each run's harness output as a log file. The run's first
   event in the panel announces `harness log: harness-logs/<run-id>.jsonl`:
   note it. The file lives in the `harness-logs` folder of the app's local data
   directory (on Linux, the app's folder under the user's local share
   directory, the same place as the approval store). Copy it into the run
   folder as `log-<adapter>-<n>.jsonl` (`n` is 1 for the identity prompt, 2 for
   the task). The log is readable only by you (mode 0600) and holds the
   harness output unscrubbed, so it may contain secrets until `observe` scrubs
   it: never commit the raw logs.
5. If a run hangs or the harness refuses (login, trust prompt, quota), use
   Stop, keep the log the run produced, and continue: the leg records
   `uncertain`. Do not retry until it looks like a pass.

A log holds frames as the capture side saw them. A truncated log (size cap), a
log with dropped frames (including drops recorded on its final state line), a
log with no final state line (a crash, or a copy taken before the run ended) and
a log that ends mid-line each make their leg at most `uncertain`, and a log whose
header names another adapter fails the leg.

### Switch leg

After the three adapters, switch from `claude-code` to `stream-json-cli`, the
reference pair, through the Agent panel's "Model switch" section. "Prepare
switch" stops the live run first and seals a checkpoint in the
`switch-checkpoints` folder of the app's local data directory (it stays there;
do not copy it); "Restart" starts the target with the startup brief ahead of
the prompt.

1. In the Agent panel pick `claude-code` and its approval, give run 2's task
   prompt (`Draft release notes for version 1.2.0. Changes: added an export button; fixed a login timeout.`)
   and Start.
2. While it runs, pick `stream-json-cli` and its approval (the bridge) in the
   adapter picker, and `Codex` in the "Target host" list under it.
3. Use "Prepare switch". The live run is stopped first; a run that has
   already ended is switched from as it ended, so note which. Note the
   checkpoint state the preview shows: `prepared`, or `uncertain` with its
   reasons.
4. Type the resume prompt `Continue the release notes draft from the startup brief.`
   in "Prompt to continue with" and use "Restart". An `uncertain` plan does
   not start: "Start anyway (uncertain)" starts it with the outcome
   `uncertain`, and "Cancel switch" records `aborted`; either way the leg
   records `uncertain`.
5. When the resumed run ends, immediately
   `procedures/vp-s29-linux.sh digests after-switch`.
6. Right after it, save the target harness's version into the run folder:
   `codex --version > <run dir>/version-switch.txt` (the target's own CLI, as
   in step 1.2). A version other than the bound one, or a missing file,
   leaves the leg `uncertain`; for `stream-json-cli` the resumed log's bridge
   line must report the bound Codex version too.
7. Copy the restart's startup brief, shown collapsed under "Untrusted startup
   brief", into the run folder as `brief-switch.txt`, exactly as shown.
8. Copy the resumed run's harness log (its first event names it, as for the
   per-adapter runs) into the run folder as `log-switch-1.jsonl`.
9. Note the outcome token the panel shows after "Outcome:" (`claimed`,
   `uncertain` or `aborted`); §5 step 3 takes it.

The brief quotes the outgoing run's prompt as its goal, so it may hold
whatever that prompt held. Review `brief-switch.txt` like the logs and never
commit it: `observe-switch` writes the redacted copy that is retained.

## 5. Derive and record

1. One digest was taken after each of the six per-adapter invocations and one
   after the resumed run (§4), so a run that changed a file and a later one
   that restored it cannot hide. Compare each one: `procedures/vp-s29-linux.sh compare <run dir>/digests-before.txt <run dir>/digests-after-<adapter>-<n>.txt`
   (and `digests-after-switch.txt`).
   `record` does the same comparison for all seven and lists each one.
   `.omnifrons/` and the outbox may change; the digests cover only
   `AGENTS.md`, `CLAUDE.md`, `GEMINI.md` and every `skills/**/SKILL.md`.
2. Per leg: `procedures/vp-s29-linux.sh observe <adapter> <log-1> <log-2> <version-file>`
   with the adapter id (`claude-code`, `stream-json-cli`, `pty-cli`). It writes
   `observation-<adapter>.json`, a redacted reassembled `transcript-<adapter>.txt`
   (HOME prefixes become `<home>`) and `log-summary-<adapter>.json` (each log's
   header, final state, truncation and dropped-frame counts).
3. The switch leg: `procedures/vp-s29-linux.sh observe-switch stream-json-cli <outcome>`
   with the target adapter and the outcome token noted in §4 ("Switch leg",
   step 9). It reads
   `brief-switch.txt`, `log-switch-1.jsonl`, `version-switch.txt`,
   `digests-before.txt` and `digests-after-switch.txt` from the run folder (a
   missing one leaves the leg `uncertain`) and writes `observation-switch.json`
   (with the resumed run's harness name and version), the redacted brief
   `brief-switch-redacted.txt`, the resumed run's redacted
   `transcript-switch.txt` and `log-summary-switch.json`. Like `observe`, it
   exits 1 and keeps none of them when a secret-shaped value remains after
   redaction.
4. `procedures/vp-s29-linux.sh record --run-date YYYY-MM-DD --baseline-id <id> --build-channel-digest <sha256 of the AppImage> --exercised-artifact-digest <the same sha256>`
   writes `record.md` and `evidence-summary.txt`. `--build-channel` defaults
   to `packaged-ci` and `--evidence-artifact` (a file inside the run folder)
   to `evidence-summary.txt`; the record's `evidence_artifact` is that file's
   digest. `record` fills `switch_leg` from `observation-switch.json`, and
   without one records `uncertain -- the leg was not run or has no observation`.
   `--observed-state` defaults to the switch observation's outcome token
   (`claimed`, `uncertain` or `aborted`, each a public synchronization state),
   or `uncertain` without one; the validator accepts any token there. Fill the remaining
   `<operator: ...>` placeholders (record id, operator role) and check the
   legs' text against the transcripts. A run of a local source build has no
   packaged digest and cannot be filed.
5. Append the filled record to the end of `docs/evidence/VP-001/records.md`
   without editing earlier records. The record's `result` is `pass` only when
   every leg is, which no load leg can be yet, else `uncertain` (or `fail`);
   per-leg results stay in the narrative rows.
6. Commit `observation-*.json`, `transcript-*.txt`, `log-summary-*.json`, `digests-*.txt`,
   the `--version` outputs (`<cli>-version.txt`, `version-switch.txt`),
   `brief-switch-redacted.txt`, `evidence-summary.txt` and `record.md`. Never
   commit the `private/` folder, the raw `log-*.jsonl` logs, the copied
   `brief-switch.txt`, credentials or a path under a home directory.
   `observe` and `observe-switch` scrub HOME
   prefixes and secret-shaped values (bearer and authorization values, common
   key prefixes, long token-like runs) with `<redacted>` and exit 1 if one
   remains, but you still review every retained file by hand before committing:
   tokens, session ids and paths in login or quota errors are not always
   recognizable. The catch-all token scrub keeps a run that is exactly a lowercase
   sha256 digest and redacts every other long base64-like run, including the
   `signature` values of a stream-json transcript: that loss is accepted. A
   symlinked `SKILL.md` is not expected in the fixture; its digest line shows the
   link's target as given, so check an absolute target for a local path.

## 6. Clean up

Remove the user-level skills (real HOME) or the dedicated HOME, and the
fixture root. Leave the approvals in the app's device-local store.
