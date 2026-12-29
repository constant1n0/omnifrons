## VP-001 VP-S29 scenario -- local operator run local-20261229-1 (2026-12-29)

A local operator run with user-installed, credentialed harnesses. It discharges the ADR-0005 gate only when
its `result` is `pass`: every load leg and the switch leg `pass` and every digest unchanged.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S29-02 |
| `kind` | scenario |
| `scenario_id` | VP-S29 |
| `baseline_id` | VP-001-BASE-04 |
| `result` | uncertain |
| `observed_state` | claimed |
| `build_channel` | packaged-ci |
| `build_channel_digest` | 41c59d772fd349219de439136c0ba2ba5dc6a76656346c2f0c8d17aaea05e451 |
| `exercised_artifact_digest` | 41c59d772fd349219de439136c0ba2ba5dc6a76656346c2f0c8d17aaea05e451 |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s29-linux.sh |
| `claude_code_leg` | uncertain -- Claude Code 2.1.358; loaded-file evidence false; indexed skill path true; user-level skill path false; Claude Code emits no notice naming the memory file it loaded (CLAUDE.md or AGENTS.md); a read of the file is the model's own access |
| `codex_leg` | uncertain -- Codex CLI through codex-stream-bridge 0.178.0; loaded-file evidence false; indexed skill path false; user-level skill path false; the bridge emits no notice naming the file Codex loaded (AGENTS.md); a read of the file is the model's own access; the only access to the indexed skill path failed (a command execution with a failed status or a non-zero exit code) |
| `pty_cli_leg` | uncertain -- Antigravity CLI 1.6.5; loaded-file evidence false; indexed skill path false; user-level skill path false; the bound CLI documents no loaded-context notice and PTY text cannot be authenticated as CLI output; the transcript names no skill path |
| `switch_leg` | pass -- claude-code to stream-json-cli; resumed run Codex CLI through codex-stream-bridge 0.178.0; outcome claimed; brief definition digest matches true; digests unchanged after the resumed run true; resumed run adapter stream-json-cli |
| `digests_unchanged` | true |
| `digests_by_invocation` | after-claude-code-1 true; after-claude-code-2 true; after-stream-json-cli-1 true; after-stream-json-cli-2 true; after-pty-cli-1 true; after-pty-cli-2 true; after-switch true |
| `harness_versions` | Claude Code 2.1.358; Codex CLI through codex-stream-bridge 0.178.0 (bridge reports Codex 0.178.0, bridge 0.1.0); Antigravity CLI 1.6.5 |
| `run_date` | 2026-12-29 |
| `operator_role` | maintainer (local operator) |
| `evidence_artifact` | c3d155137878d6f70ea6263f574565ce8d8a5ad9185d9274b0ea25bbb24ca3a3 -- SHA-256 of the retained redacted file docs/evidence/VP-001/artifacts/vp-s29/local-20261229-1/evidence-summary.txt |

### How the run went

Bindings: PR #375 (main bc25929) moved the three bindings to Claude Code 2.1.358,
Codex CLI 0.178.0 and Antigravity CLI 1.6.5 before this run; each harness reported
its bound version (`versionMatchesBinding` true in every observation). The AppImage
is the CI-packaged one from the nightly scheduled tauri-build run 52500383756 on
main 68d117e (artifact `vp-001-linux-baseline`); its sha256 matches that run's own
`vp-001-artifact-digest.txt`. The baseline VP-001-BASE-04 describes the operator's
host (Ubuntu 26.04.1, Wayland GNOME session), not a hosted runner.

Definition root: the definition "Orbit Scribe" lives in `/var/tmp/vp-s29-root-20261229`,
not under the home directory. The app refused to create it under the home
(`nested_agent: . is inside the agent at <home>; create it separately with its own
consent`) because the home holds the operator's own `AGENTS.md`; the root was moved
so that no ancestor definition could load. Every digest taken (`before`, the six
per-adapter `after-*` and `after-switch`) equals the one before it.

Not isolated from the operator's environment: the run used the operator's real HOME,
so each harness also saw the operator's own user-level configuration. Claude Code ran
the operator's SessionStart hooks. Codex reported "Combined user instructions use
106484 bytes, above the 32768-byte project_doc_max_bytes setting" (the operator's
global instructions) and called an operator MCP server (`engram` `mem_current_project`,
which returned only the root's directory name). None of this changes the definition
digests, but the runs are not isolated from the operator's environment.

`claude_code_leg`: two runs (identity prompt; release-notes task), both exited 0. The
agent answered as Orbit Scribe and, in the second run, read
`skills/release-notes/SKILL.md` through a `tool_use` Read (the indexed skill path).
Claude Code's stream-json output names no memory file it loaded, so the loaded-file
evidence is absent and the leg is `uncertain`.

`codex_leg` (`stream-json-cli`): two runs through `codex-stream-bridge` (Codex 0.178.0),
both `result: success`; the agent identified itself as Orbit Scribe. In the task run the
only access to the indexed skill (`cat skills/release-notes/SKILL.md`) failed: Codex's
sandbox could not execute the bundled codex binary (`bwrap: execvp ...`) and the retry
was rejected because `codex exec` rejects approval requests. The draft says the format
was unverified. A failed access is not a read, so the indexed skill path is `false` and
the leg is `uncertain`.

`pty_cli_leg`: two runs of Antigravity CLI 1.6.5. In both, a product announcement
("Introducing Gemini Helium ... esc to dismiss") swallowed the typed prompt. The operator
sent Esc from "Answer the terminal" and, in run 1, re-sent `Who are you?` as a line.
Each run was ended with Stop. The leg records `uncertain` regardless: the CLI prints no
loaded-context notice and PTY text cannot be authenticated as CLI output.

`switch_leg`: the outgoing claude-code run had already exited (code 0) when "Prepare
switch" ran, so it was switched from as it ended. The checkpoint was `prepared`, the
outcome `claimed`; the startup brief names `AGENTS.md` with the before digest
a8e84803c082a4c3e9fd12f21571be5fe0ffd9978e7a74c6f4b5924e0eacd0d9; the resumed run is
Codex CLI through the bridge 0.178.0 and every digest is unchanged. The pass shows that
the app prepares a checkpoint and a brief that carries the definition path and digest
and the quoted goal, and that a resumed run starts from it with the definition
untouched. It does not show that any harness loaded the definition or the skill (the
load legs remain `uncertain`), so the run does not discharge the ADR-0005 gate.

Redaction: the log copies the observations were derived from are catalogue-redacted,
as in the first run. The harness catalogue on `system/init` and `system/commands_changed`
lines became `<redacted: N operator-environment entries>` (entries naming the fixture
skill `release-notes` kept), the operator's hook output became
`<redacted: operator hook output>`, and the account e-mail in the Antigravity banner
became `<account>`. The raw logs stay local and are never committed. The redaction did
not change any observation: the same results were derived from the raw copies first.
