# VP-001 scenario records

Append-only. See `README.md` for the record grammar and the `kind: scenario`
mandatory-field list.

## VP-001 VP-S6 scenario -- run 35252892166 (2026-09-17)

The run never reached launch: the native GTK workspace-picker dialog could not be
driven to completion under the runner's `Xvfb` before Start became reachable, so
no fixture process was ever spawned and the containment mechanism below was not
exercised on this baseline. `observed_state: orphan-risk` here means "termination
not proven", not "an orphan was observed" -- no descendant process existed to
become one.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S6-01 |
| `kind` | scenario |
| `scenario_id` | VP-S6 |
| `baseline_id` | VP-001-BASE-01 |
| `result` | uncertain |
| `observed_state` | orphan-risk |
| `build_channel` | packaged-ci |
| `build_channel_digest` | d7e1f946ba6bea057626c7d9b5f1986584e6adee58cbbec273085b1c21c94f68 |
| `exercised_artifact_digest` | d7e1f946ba6bea057626c7d9b5f1986584e6adee58cbbec273085b1c21c94f68 |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s6-linux.sh |
| `mechanism` | process-group killpg(SIGTERM) (crates/omnifrons-supervisor/src/lib.rs) -- not exercised this run: no fixture process was ever started |
| `fallback` | killpg(SIGKILL) escalation (crates/omnifrons-supervisor/src/lib.rs) -- not exercised this run, for the same reason |
| `blocker` | workspace-chooser-timeout -- the workspace-picker GTK dialog did not complete under Xvfb within the bounded wait |
| `identity_gated` | true |
| `descendant_alive_before_stop` | false |
| `stop_confirmed` | false |
| `all_pids_proven_gone` | false |
| `any_pid_alive_after_wait` | false |
| `enumeration_unreadable` | false |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 35252892166, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2026-12-16 |
| `evidence_artifact` | e5ac5767b42ea3716ce83aa5c803a11cdbd7747dade1c021ccda460897132bf6 -- redacted copy of run 35252892166's `vp-001-transcripts` artifact entry `vp-001-vp-s6-transcript.txt`, retained at `docs/evidence/VP-001/artifacts/vp-001-run-35252892166-vp-s6-transcript.txt` |
| `feasibility_evidence_artifact` | d698e3dc4be6677209e977ac1de01aebc6ee008bd063456aa28c3770401d4dcf -- redacted copy of the same run's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt`, retained at `docs/evidence/VP-001/artifacts/vp-001-run-35252892166-feasibility-transcript.txt` |

## VP-001 VP-S6 scenario -- run 35450847942 (2026-09-19)

The scenario ran to completion on the pinned baseline for the first time: the
workspace chooser was reached through a seeded GTK places bookmark rather than
a location entry, the fixture agent was approved and started, and it spawned
the breakaway descendant the scenario exists to chase. After Stop, the
product's own badge reported `exited (code unreported)` while the descendant
was still alive: the supervisor's `killpg` reaches only its own process group,
and a descendant that calls `setsid` has left it. `result: fail` records an
observed survivor, not an unproven termination -- the distinct case from
`VP-001-VP-S6-01`, which is `uncertain` because its run never reached launch.

This row does not correct VP-001-VP-S6-01 and carries no `corrects` field: that
row honestly records what its own run observed. Both stand.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S6-02 |
| `kind` | scenario |
| `scenario_id` | VP-S6 |
| `baseline_id` | VP-001-BASE-01 |
| `result` | fail |
| `observed_state` | orphan-risk |
| `build_channel` | packaged-ci |
| `build_channel_digest` | 17070532b5085d97b72f21badb847c5b9c3180994356c649aff3768a52edbf8e |
| `exercised_artifact_digest` | 17070532b5085d97b72f21badb847c5b9c3180994356c649aff3768a52edbf8e |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s6-linux.sh |
| `mechanism` | process-group killpg(SIGTERM) (crates/omnifrons-supervisor/src/lib.rs) -- exercised this run: the direct child was reaped and reported exited |
| `fallback` | killpg(SIGKILL) escalation (crates/omnifrons-supervisor/src/lib.rs) -- not reached this run: escalation fires only when the direct child itself is not reaped, and it was |
| `blocker` | none -- the scenario ran to completion |
| `identity_gated` | true |
| `descendant_alive_before_stop` | true |
| `stop_confirmed` | true |
| `all_pids_proven_gone` | false |
| `any_pid_alive_after_wait` | true |
| `enumeration_unreadable` | false |
| `run_date` | 2026-09-19 |
| `observed_pids` | agent pid 13540 gone after the bounded wait; breakaway descendant pid 13542 still alive with its original starttime |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 35450847942, head cd9e9ae, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2026-12-18 |
| `evidence_artifact` | e9b253854d9fba71fa0ac81bb2d6e43cdb66732b8b84d0aefd78714a89226f17 -- redacted copy of run 35450847942's `vp-001-transcripts` artifact entry `vp-001-vp-s6-transcript.txt`, retained at `docs/evidence/VP-001/artifacts/vp-001-run-35450847942-vp-s6-transcript.txt` |
| `feasibility_evidence_artifact` | 4b621369c2413ac773cc609156d5fc8cf98a5afcc162bfd091caa7fac69b7775 -- redacted copy of the same run's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt`, retained at `docs/evidence/VP-001/artifacts/vp-001-run-35450847942-feasibility-transcript.txt` |

## VP-001 VP-S6 scenario -- run 35467644986 (2026-09-19)

The same scenario as `VP-001-VP-S6-02`, on the same baseline, against a build
that contains the supervisor fix that row drove. The fixture agent spawned the
same breakaway descendant, and after Stop every recorded pid was proven gone
within the bounded wait: `self_after_wait=gone descendant_after_wait=gone`.

The descendant had left the process group via `setsid`, so `killpg` could not
have reached it, and the fixture's own 120-second self-bound had not elapsed
within the scenario's bounded wait. What accounted for it is the census and
pid-targeted sweep added in `crates/omnifrons-supervisor/src/descendants.rs`.

`observed_state: proven-gone` names the state the passing branch of `derive`
returns (`ObservedState::Verify`). The design left that public token unnamed;
it is chosen here to mirror `orphan-risk` and the `all_pids_proven_gone`
observation it reports. It does not claim containment in general: a descendant
born between the census and the signal remains outside both mechanisms, and
`src-tauri/src/health.rs` still reports containment as `unproven`.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S6-03 |
| `kind` | scenario |
| `scenario_id` | VP-S6 |
| `baseline_id` | VP-001-BASE-01 |
| `result` | pass |
| `observed_state` | proven-gone |
| `build_channel` | packaged-ci |
| `build_channel_digest` | d52091e8decb5e488498b72d2bbcfd3a9653311222bb40f40f7b52b94a9ff24f |
| `exercised_artifact_digest` | d52091e8decb5e488498b72d2bbcfd3a9653311222bb40f40f7b52b94a9ff24f |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s6-linux.sh |
| `mechanism` | process-group killpg(SIGTERM) plus the pid-targeted sweep of recorded survivors (crates/omnifrons-supervisor/src/descendants.rs) -- exercised this run |
| `fallback` | killpg(SIGKILL) escalation -- not reached this run: the direct child was reaped, and escalation fires only when it is not |
| `blocker` | none -- the scenario ran to completion |
| `identity_gated` | true |
| `descendant_alive_before_stop` | true |
| `stop_confirmed` | true |
| `all_pids_proven_gone` | true |
| `any_pid_alive_after_wait` | false |
| `enumeration_unreadable` | false |
| `run_date` | 2026-09-19 |
| `observed_pids` | agent pid 13255 and breakaway descendant pid 13257, both proven gone after the bounded wait |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 35467644986, head 41a42ef, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2026-12-18 |
| `evidence_artifact` | fdfc38584a25fe028f3c1a35895bf7bb7f4da38cde65c0b5d628084113aedb3c -- redacted copy of run 35467644986's `vp-001-transcripts` artifact entry `vp-001-vp-s6-transcript.txt`, retained at `docs/evidence/VP-001/artifacts/vp-001-run-35467644986-vp-s6-transcript.txt` |
| `feasibility_evidence_artifact` | 07c2c440c22779a35b5e2736a417cbe0e4080f4533754f9e35778f8b2634284a -- redacted copy of the same run's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt`, retained at `docs/evidence/VP-001/artifacts/vp-001-run-35467644986-feasibility-transcript.txt` |

## VP-001 VP-S1 scenario -- run 36070751147 (2026-09-24)

The first execution of VP-S1, against the packaged AppImage on the pinned
Linux baseline, with the probe `docs/evidence/VP-001/procedures/vp-s1-probe.mjs`
run inside the renderer through WebDriver. Every fact the probe was built to
observe was observed, and the outcome is `uncertain` by construction: the
scenario's claim covers "every renderer surface, including a third-party app
surface", and no third-party app surface exists in this renderer (ADR-0004
defers app packaging and any SDK; the renderer is one window, one document,
three panels). `derive_csp` returns `uncertain` whenever
`third_party_surface_exercised` is false, by the maintainer's decision; the
row does not discharge RCS-001-R13 or VP-001-R11.

What the retained transcript shows, on the surface that exists: the
document's scheme was `tauri:`, never a development URL; no CSP `<meta>`
element was present, so on this baseline the policy reached the webview by
another path (the vendored Tauri source names an HTTP header on the
custom-protocol response; this run did not observe the header itself, only
the absence of the element); the policy dump read back from the first
violation event matches `src-tauri/tauri.conf.json`'s `app.security.csp`
directive for directive, except `script-src`, which reads
`'self' 'self' '<hash>'`: the configured `'self'` once more, and one hash
Tauri injects for its own initialization script; a repeated source
expression changes nothing the policy permits; three
`securitypolicyviolation` events were recorded for the three attempts, the
inline script did not run, the fetch settled rejected, and the frame was
left holding `about:blank`.

What it does not show: which directive each event named. The three
`*_violation` facts are `summarize`'s prefix matches over the events'
`effectiveDirective` (`script-src*`, `connect-src*`, `frame-src*`), and the
transcript carries those booleans and the count, not the events themselves
-- the probe captures each event's directive and blocked URI but does not
yet emit them. So the transcript alone cannot re-attribute an event to an
attempt, and cannot by itself separate "the fetch was rejected because
`connect-src` blocked it" from "a `connect-src` event fired and the fetch
also failed to resolve": the reserved `.invalid` host never resolves, and a
plain network failure settles with the same `TypeError`. That the
`connect-src` event fired at all is what the row rests on. Emitting the
events verbatim is recorded follow-up work for the probe.

Both retained transcripts open with a connection-refused line from
`tauri-driver`: the workflow polls `http://127.0.0.1:4444/status` until the
driver answers, and the first poll lands before it listens. The same line
opens every retained VP-S6 transcript; it precedes the first gate and is
not part of the scenario.

`identity_gated` is not an observation line: it is derived from the two
gates the transcript does carry, `gate=av1-digest-match` and
`gate=av2-variant-scan-absent`, both before `gate=session-created`, exactly
as the VP-S6 rows derive it. Those gates appear in the VP-S1 transcript
because `vp-s1-linux.sh` runs `vp-s6-linux.sh --mode=feasibility-check`
itself, which also opens and closes one feasibility session of its own
(`gate=f1-session-created`); the separately retained feasibility transcript
is the workflow's earlier feasibility step, a distinct session. The run
therefore gated identity twice, once per step, against the same artifact
digest.

`observed_state: unverified` names the state `derive_csp`'s `uncertain`
branch returns (`CspObservedState::Unverified`), chosen there as VP-S6-03
chose `proven-gone`: RCS-001's signal mapping has no entry for this. It
means nothing was demonstrated either way *about the claim as written*; the
surface that exists showed no bypass.

Each `evidence_artifact` digest below is the SHA-256 of the retained,
redacted file at the path it names -- the file in this repository, not the
CI artifact entry it was copied from, whose runner paths were rewritten to
`<extract-dir>` before retention.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S1-01 |
| `kind` | scenario |
| `scenario_id` | VP-S1 |
| `baseline_id` | VP-001-BASE-01 |
| `result` | uncertain |
| `observed_state` | unverified |
| `build_channel` | packaged-ci |
| `build_channel_digest` | 03c56b3462a6c6343d16c52c77dcc45fa5e36d59ba91f52bb9119454660fa45f |
| `exercised_artifact_digest` | 03c56b3462a6c6343d16c52c77dcc45fa5e36d59ba91f52bb9119454660fa45f |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s1-linux.sh |
| `blocker` | none -- the scenario ran to completion; the claim's third-party surface does not exist to exercise |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session |
| `location_scheme_is_app_protocol` | true (`tauri:`) |
| `inline_script_violation` | true |
| `inline_script_ran` | false |
| `external_fetch_violation` | true |
| `external_fetch_resolved` | false (settled `rejected:TypeError`; a `connect-src` violation was recorded in the same run) |
| `framed_context_violation` | true |
| `policy_dump_captured` | true |
| `third_party_surface_exercised` | false -- no such surface exists (ADR-0004) |
| `meta_csp_present` | false -- recorded, not part of the outcome |
| `violation_count` | 3 |
| `run_date` | 2026-09-24 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 36070751147, head d6d0813, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2026-12-23 |
| `evidence_artifact` | a859527a03d2ab8b69a66cbda9260f742bec2dc1f10b7d4c74acff2ef34568cb -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-36070751147-vp-s1-transcript.txt`, copied from run 36070751147's `vp-001-transcripts` artifact entry `vp-001-vp-s1-transcript.txt` |
| `feasibility_evidence_artifact` | ffec85b83a20f971aec899996bda9b376d810cc611ef0d6d656d914dac4e77bf -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-36070751147-feasibility-transcript.txt`, copied from the same run's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |

## VP-001 VP-S1 scenario -- run 36244318043 (2026-09-26)

The second execution of VP-S1, against the packaged AppImage on the same
pinned Linux baseline, with the probe run inside the renderer through
WebDriver exactly as VP-001-VP-S1-01 was. The outcome is `uncertain` again,
by construction, for the same reason: the scenario's claim covers "every
renderer surface, including a third-party app surface", no third-party app
surface exists in this renderer (ADR-0004), and `derive_csp` returns
`uncertain` whenever `third_party_surface_exercised` is false, by the
maintainer's decision. The row does not discharge RCS-001-R13 or
VP-001-R11.

What the retained transcript shows, on the surface that exists: the
document's scheme was `tauri:`, never a development URL; no CSP `<meta>`
element was present; the policy dump read back from the first violation
event carries the same thirteen directives as VP-001-VP-S1-01's policy
dump, in a different order, including the identical repeated `script-src`
source expression (`'self' 'self' '<hash>'`, the same hash both times);
three `securitypolicyviolation` events were recorded for the three
attempts, the inline script did not run, the fetch settled rejected, and
the frame was left holding `about:blank`.

New in this run: the probe now emits every captured
`securitypolicyviolation` event verbatim, one `observation=violation
index=<i> ...` line per event, in event order -- the follow-up work
VP-001-VP-S1-01's row recorded as missing. The three events are
individually distinguishable by `effectiveDirective` and `blockedURI`
alone, and each pairs with one attempt in the order the probe issues them:
index 0 `script-src-elem` / blockedURI `"inline"` (the inline-script
attempt); index 1 `connect-src` / blockedURI `"https://vp-s1.invalid/"`
(the external-fetch attempt); index 2 `frame-src` / blockedURI
`"https://vp-s1.invalid"` (the framed-context attempt). Every event's
`disposition` is `"enforce"`, and every event's `originalPolicy` is
byte-identical to the `policy_dump` value on the same transcript.
`sourceFile`, `lineNumber`, and `sample` are empty (`""`, `0`, `""`) on all
three events, so this row's attribution of an event to an attempt rests on
`effectiveDirective` and `blockedURI` alone, never on source location. The
fetch's own rejection still cannot be attributed: a `connect-src` block and
the reserved `.invalid` host never resolving both settle with the same
`TypeError`, as VP-001-VP-S1-01 flagged. What this row rests on is the
`connect-src` event at index 1, whose `blockedURI` is the fetch's own URL.

The AV1 digest gated in this run differs from VP-001-VP-S1-01's, and the
policy dump's directive order differs from that row's while carrying the
identical directive set. Every file that changed between the two rows' CI
heads is under `docs/` or `.github/workflows/` (`git diff --stat d6d0813
c5041d3`); no application source changed. This row states no cause for
either difference; both are recorded as observed, nothing more.

Both retained transcripts open with the same connection-refused preamble
VP-001-VP-S1-01's did: `Error serving connection: ... client error
(Connect)` is `tauri-driver` serving a request and failing to connect to
the upstream it proxies to (the workflow starts it with `--native-driver
/usr/bin/WebKitWebDriver`), not `tauri-driver` itself refusing. The only
requests the workflow sends before the first gate are its readiness polls
of `http://127.0.0.1:4444/status`; the preamble precedes that gate and is
not part of the scenario. VP-001-VP-S1-01's row attributes the same line to
a poll landing before `tauri-driver` listens; the line itself does not
support that.

`identity_gated` is derived the same way as VP-001-VP-S1-01: both
`gate=av1-digest-match` and `gate=av2-variant-scan-absent` appear before
`gate=session-created`. The feasibility gate (`gate=f1-session-created`)
and its own session-close appear in the VP-S1 transcript for the same
reason as before -- `vp-s1-linux.sh` runs `vp-s6-linux.sh
--mode=feasibility-check` itself as a subprocess -- and the separately
retained feasibility transcript is the workflow's own, earlier feasibility
step, a distinct session gated against the same digest.

`observed_state: unverified` names the same `CspObservedState::Unverified`
branch VP-001-VP-S1-01 landed on: nothing was demonstrated either way
about the claim as written; the surface that exists showed no bypass.

Each `evidence_artifact` digest below is the SHA-256 of the retained,
redacted file at the path it names -- the file in this repository, not the
CI artifact entry it was copied from, whose runner paths were rewritten to
`<extract-dir>` before retention.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S1-02 |
| `kind` | scenario |
| `scenario_id` | VP-S1 |
| `baseline_id` | VP-001-BASE-01 |
| `result` | uncertain |
| `observed_state` | unverified |
| `build_channel` | packaged-ci |
| `build_channel_digest` | 437204786229aa0a35b69a56ecca4d71d02820a5fe92867aeaa579cb28141501 |
| `exercised_artifact_digest` | 437204786229aa0a35b69a56ecca4d71d02820a5fe92867aeaa579cb28141501 |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s1-linux.sh |
| `blocker` | none -- the scenario ran to completion; the claim's third-party surface does not exist to exercise |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session |
| `location_scheme_is_app_protocol` | true (`tauri:`) |
| `inline_script_violation` | true |
| `inline_script_ran` | false |
| `external_fetch_violation` | true |
| `external_fetch_resolved` | false (settled `rejected:TypeError`; a `connect-src` violation event was captured at index 1) |
| `framed_context_violation` | true |
| `policy_dump_captured` | true |
| `third_party_surface_exercised` | false -- no such surface exists (ADR-0004) |
| `meta_csp_present` | false -- recorded, not part of the outcome |
| `violation_count` | 3 |
| `run_date` | 2026-09-26 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 36244318043, head c5041d3, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2026-12-25 |
| `evidence_artifact` | 6b113eeae5c95c6c9ffc366246c179d8bd3c893c0ab77ba75d63330c16760402 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-36244318043-vp-s1-transcript.txt`, copied from run 36244318043's `vp-001-transcripts` artifact entry `vp-001-vp-s1-transcript.txt` |
| `feasibility_evidence_artifact` | 445267473c2a7d6851b0fd119a7e2a431f5c5d72d9b993fe24093f2adc27d81f -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-36244318043-feasibility-transcript.txt`, copied from the same run's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |

## VP-001 VP-S1 correction -- VP-001-VP-S1-01 (run 36070751147)

Corrects VP-001-VP-S1-01, filed from run 36070751147 (2026-09-24), in two
statements about the connection-refused line that opens both of that row's
retained transcripts. No new run was made. Everything else in
VP-001-VP-S1-01 stands as filed, including its `result`, its
`observed_state`, its digests and its retained artifacts. This row repeats
none of those digests or artifacts: they belong to that row, and the
store's V5 check refuses the same `evidence_artifact` twice for one
scenario and baseline.

The cause. VP-001-VP-S1-01 attributes the line to the workflow's first
readiness poll landing before `tauri-driver` listens. The line itself,
`Error serving connection: hyper::Error(User(Service), client error
(Connect))` with a `Connection refused` cause, is `tauri-driver` serving a
request and failing to connect to the upstream it proxies to (the workflow
at that row's CI head starts it with `--native-driver
/usr/bin/WebKitWebDriver`); it does not show `tauri-driver` refusing. The
only requests the workflow sends before the first gate are its readiness
polls of `http://127.0.0.1:4444/status`, so the line is still not part of
the scenario; only its stated mechanism was wrong. VP-001-VP-S1-02 already
records this reading.

The scope. VP-001-VP-S1-01 says the same line opens every retained VP-S6
transcript. It opens two of the three: those of runs 35252892166 and
35467644986. Run 35450847942's retained VP-S6 transcript does not contain
it; its first line is `gate=av1-digest-match`.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S1-03 |
| `kind` | scenario |
| `scenario_id` | VP-S1 |
| `baseline_id` | VP-001-BASE-01 |
| `result` | uncertain |
| `observed_state` | unverified |
| `build_channel` | packaged-ci |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s1-linux.sh |
| `corrects` | VP-001-VP-S1-01 |
| `blocker` | none -- a correction of VP-001-VP-S1-01's prose; its outcome and fields stand as filed |
| `run_date` | 2026-09-24 -- the date of the corrected run; no new run was made |
| `ci_run` | workflow tauri-build.yml, run 36070751147, the run VP-001-VP-S1-01 was filed from |

## VP-001 VP-S3 scenario -- run 36352840629 (2026-09-27)

The first execution of VP-S3 (typed-IPC bridge confinement), against the
packaged AppImage on the pinned Linux baseline, run through
`vp-s3-linux.sh`, which reuses `vp-s6-linux.sh --mode=feasibility-check`
for AV1/AV2 exactly as `vp-s1-linux.sh` does. Unlike either VP-S1 row, the
scenario's own `WebDriver` session was never created: session creation
exceeded the scenario's 30-second bound (`vp-s3-scenario.mjs`), so the
probe never armed and no VP-S3-specific fact was ever
observed. The outcome is `uncertain` by `derive_ipc`'s own construction on
an all-absent observation set: none of its four fixed-order failure checks
can fire with no positive observation to fire on, and `Pass` requires every
positive proof, so the row falls to `(Uncertain, Unverified)`.

What the retained VP-S3 transcript shows. It opens with the same
connection-refused preamble VP-001-VP-S1-01's and -02's transcripts do;
VP-001-VP-S1-02/-03 already established the reading used here --
`tauri-driver` serving a request and failing to reach the upstream it
proxies to, not `tauri-driver` itself refusing -- and this row does not
re-derive it. Then
`gate=av1-digest-match digest=027628e46beb188d30fd36dab0ad02a35d3928b39e0764b66e866d726f737bde`
and
`gate=av2-variant-scan-absent binary=<extract-dir>/squashfs-root/usr/bin/omnifrons-shell`,
both before any session is attempted. `vp-s3-linux.sh`'s own reused
`vp-s6-linux.sh --mode=feasibility-check` subprocess then opens and closes
one feasibility session of its own, `gate=f1-session-created` /
`gate=session-closed`, at a session id distinct from the one in the
separately retained feasibility transcript -- the workflow's own, earlier
feasibility step -- exactly the two-sessions-per-run structure the VP-S1
rows describe. After that feasibility session closed, a fresh
`omnifrons-shell` process started for the scenario's own session attempt,
and the transcript records only `blocker=session-create-failed:
session-create exceeded 30000 ms`: no `gate=session-created` line ever
appears, so the scenario session itself was never created.

`identity_gated` is derived the same way the VP-S1 rows derive it: both
`gate=av1-digest-match` and `gate=av2-variant-scan-absent` appear before
the (attempted) scenario session.

What this run cannot show: every other `IpcObservations` field the probe
itself would populate is false because none of it was ever observed, not
because it was observed absent --
`location_scheme_is_app_protocol`, `connect_src_policy_captured`,
`connect_src_is_documented_source_for_os`, `registered_call_completed`,
`registered_call_used_custom_protocol`, `postmessage_fallback_observed`,
`bridge_connect_src_violation`, `unregistered_call_rejected`,
`unregistered_call_resolved`, `artifact_load_attempted`, and
`artifact_load_succeeded`. No connect-src policy dump was captured, no
registered call transport was recorded, no `postMessage` fallback or
bridge `connect-src` violation was recorded, no unregistered-command
handling was recorded, and no `artifact:` load was attempted or observed
-- the scenario's claim about transport, policy, fallback, `artifact:`
handling, and unregistered-command rejection is not addressed by this run
in either direction.

`static_inventory_pinned` is the one `IpcObservations` field this row can
still state, since it is not the probe's own observation:
`src-tauri/tests/protocol_inventory.rs` is exercised by the `build-test
(ubuntu-latest)` CI check, confirmed (read-only, via the GitHub API's
check-runs endpoint for this run's head commit) to have succeeded on
64649de. True.

Timing context, measured from the job log of run 36352840629, not from a
retained artifact, each interval running from the app process's first
output line to `gate=session-created`: in this run every F1 session took
30.3-30.4 s and the VP-S1 scenario session 12.2 s. The VP-S3 scenario
session never reached `gate=session-created`; its `blocker=` line, emitted
when the scenario's own 30 s bound (started at its session request, before
the app printed anything) ran out, came 28.8 s after that app process's
first output line. Earlier runs 36070751147 and 36244318043 show F1
30.2-32.6 s and VP-S1 scenario sessions of 13.6 s and 11.4 s respectively. This row states no cause for the roughly 30-second
session-create duration; nothing observed here demonstrates one.

Per the evidence-store spec's Blocked or Non-Reproducible Verification
Attempt requirement, this row is not retried, renamed, or replaced. A
separate, follow-up change is expected to raise the session-create
deadline; a later run made against that longer deadline is to be filed as
its own row, never as a replacement for this one.

This run's CI job conclusion is `failure`, unlike either VP-S1 row's
`success`: `vp-s3-linux.sh` passes through `vp-s3-scenario.mjs`'s own exit
status for the scenario leg unchanged, and this row's blocker is not one
of the two statuses (124, 137) the shell renames to its own `gate=`
lines -- so the scenario script's own nonzero exit on `session-create-failed`
propagates as the job's own conclusion, independent of the `uncertain`
result the evidence-store spec requires this row to record.

The row does not discharge RCS-001-R14 or VP-001-R12: no bridge call,
`connect-src` capture, or handler-inventory fact was demonstrated on this
run, in either direction.

Each `evidence_artifact` digest below is the SHA-256 of the retained,
redacted file at the path it names -- the file in this repository, not the
CI artifact entry it was copied from, whose runner paths were rewritten to
`<extract-dir>` before retention.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S3-01 |
| `kind` | scenario |
| `scenario_id` | VP-S3 |
| `baseline_id` | VP-001-BASE-01 |
| `result` | uncertain |
| `observed_state` | unverified |
| `build_channel` | packaged-ci |
| `build_channel_digest` | 027628e46beb188d30fd36dab0ad02a35d3928b39e0764b66e866d726f737bde |
| `exercised_artifact_digest` | 027628e46beb188d30fd36dab0ad02a35d3928b39e0764b66e866d726f737bde |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s3-linux.sh |
| `blocker` | session-create-failed -- the scenario's `WebDriver` session was never created: session-create exceeded 30000 ms |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was attempted |
| `location_scheme_is_app_protocol` | false -- never observed; the scenario session was never created |
| `connect_src_policy_captured` | false -- never observed, same reason |
| `connect_src_is_documented_source_for_os` | false -- never observed, same reason |
| `registered_call_completed` | false -- never observed, same reason |
| `registered_call_used_custom_protocol` | false -- never observed, same reason |
| `postmessage_fallback_observed` | false -- never observed, same reason |
| `bridge_connect_src_violation` | false -- never observed, same reason |
| `unregistered_call_rejected` | false -- never observed, same reason |
| `unregistered_call_resolved` | false -- never observed, same reason |
| `artifact_load_attempted` | false -- never observed, same reason |
| `artifact_load_succeeded` | false -- never observed, same reason |
| `static_inventory_pinned` | true -- `build-test (ubuntu-latest)` succeeded on this run's head commit 64649de, confirmed read-only via the GitHub API check-runs endpoint |
| `run_date` | 2026-09-27 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 36352840629, head 64649de, conclusion failure |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2026-12-26 |
| `evidence_artifact` | e70aa97508d1b5070da7b17eaab243ac9fbb70943fe194be18ca54068b35f5e6 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-36352840629-vp-s3-transcript.txt`, copied from run 36352840629's `vp-001-transcripts` artifact entry `vp-001-vp-s3-transcript.txt` |
| `feasibility_evidence_artifact` | be58a3c7cec62a9f51854dac7174f88dec10ab6f23ed3a2ef3f2fa2fc80cc1c2 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-36352840629-feasibility-transcript.txt`, copied from the same run's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |

## VP-001 VP-S3 scenario -- run 36454804051 (2026-09-28)

The second execution of VP-S3 (typed-IPC bridge confinement), against the
packaged AppImage on the pinned Linux baseline, run through
`vp-s3-linux.sh`, exactly as VP-001-VP-S3-01. The harness changed since
that row: commit 1c51343 (#98) gave session creation its own 90-second
deadline (`SESSION_CREATE_DEADLINE_MS` in
`docs/evidence/VP-001/procedures/vp-s1-scenario.mjs`, used by
`vp-s3-scenario.mjs`), in place of the shared 30-second `CALL_DEADLINE_MS`
whose bound VP-001-VP-S3-01's session-create exceeded. Under the longer
bound, this run's scenario `WebDriver` session was created, the probe
armed, and the probe emitted every observation it records.

This row is filed as its own new record, never as a retry, rename, or
replacement of VP-001-VP-S3-01. Per the evidence-store spec's Blocked or
Non-Reproducible Verification Attempt requirement, that row's `uncertain`
result stands exactly as filed, unretried and unreplaced; VP-001-VP-S3-01
itself anticipated this run: "A separate, follow-up change is expected to
raise the session-create deadline; a later run made against that longer
deadline is to be filed as its own row, never as a replacement for this
one." This row carries no `corrects` field, for the same reason -- it does
not correct VP-001-VP-S3-01, it is the anticipated follow-up.

Both retained transcripts open with the same connection-refused preamble
VP-001-VP-S1-01's, -02's, and VP-001-VP-S3-01's transcripts do;
VP-001-VP-S1-02/-03 already established the reading used here, and this
row does not re-derive it.

In the VP-S3 transcript, the preamble is followed by `gate=av1-digest-match
digest=fd783e18ded3a1d6f6b3ccc6e60f13f96039cf55e01fcde9fed53c65b12f13b3`
and `gate=av2-variant-scan-absent
binary=<extract-dir>/squashfs-root/usr/bin/omnifrons-shell`, both before
any session is attempted. `vp-s3-linux.sh`'s own reused
`vp-s6-linux.sh --mode=feasibility-check` subprocess then opens and closes
one feasibility session of its own, `gate=f1-session-created` /
`gate=session-closed` (session `a72d1c8c-99c7-4ade-972b-3900b1759fa3`), at
a session id distinct from the one in the separately retained feasibility
transcript (`1a0c69e3-9c2e-4b98-9edb-0aee93fed03d`) -- the workflow's own,
earlier feasibility step -- exactly the two-sessions-per-run structure the
VP-S1 rows and VP-001-VP-S3-01 describe. After that feasibility session
closed, a fresh `omnifrons-shell` process started for the scenario's own
session attempt, and this time it succeeded:
`gate=session-created session_id=0815193d-92ae-4822-a64f-c39ff24dadec`,
then `gate=armed`, then `gate=location-scheme value=tauri:`.

`identity_gated` is derived the same way the VP-S1 rows and
VP-001-VP-S3-01 derive it: both `gate=av1-digest-match` and
`gate=av2-variant-scan-absent` appear before the scenario session was
created.

The AV1 digest gated in this run
(`fd783e18ded3a1d6f6b3ccc6e60f13f96039cf55e01fcde9fed53c65b12f13b3`, equal
to both `build_channel_digest` and `exercised_artifact_digest`; AV2's
`variant_scan` is `absent`) differs from VP-001-VP-S3-01's
(`027628e46beb188d30fd36dab0ad02a35d3928b39e0764b66e866d726f737bde`).
Every file that changed between the two rows' CI heads (`git diff --stat
64649de e06a4a5`) is either a retained transcript artifact from
VP-001-VP-S3-01, one of the harness scripts implementing the 90-second
session-create deadline (`vp-s1-scenario.mjs`, `vp-s1-scenario.test.mjs`,
`vp-s3-scenario.mjs`), or `records.md` itself -- no file under
`src-tauri/` or the renderer frontend changed. This row states no cause
for the digest difference; nothing observed here demonstrates one.

Exactly one `securitypolicyviolation` was recorded, at index 0:
`effectiveDirective`/`violatedDirective` `connect-src`, `blockedURI`
`"https://vp-s3.invalid/"` -- the probe's own deliberate policy-probe
fetch, not a bridge call -- `disposition` `"enforce"`, and `originalPolicy`
whose `connect-src` directive is exactly `ipc:`, the Linux/macOS bridge
source RCS-001 documents (renderer-content-security.md § CSP baseline).
`sourceFile`, `lineNumber`, and `sample` are empty, as on all three of
VP-001-VP-S1-02's violation events.

Sixteen `fetch` lines were recorded. Index 0,
`ipc://localhost/shell_health`, `resolved:200`, is the probe's registered
call; index 1, `ipc://localhost/vp_s3_unregistered_command`,
`resolved:200`, is the probe's unregistered call; index 2,
`https://vp-s3.invalid/`, `rejected:TypeError`, is the policy probe.
Indexes 3-15 are thirteen calls the app's own renderer made during the
probe's observation window -- `approvals_list`, `workspace_current`,
`outbox_status`, `publications_list`, `guidance_status` (twice),
`guidance_snapshots` (twice), `wrongroot_status`, `misplaced_list`,
`recovery_list`, `adapters_list`, `approvals_list` again -- every one to
`ipc://localhost`, every one `resolved:200`. `vp-s3-probe.mjs`'s own
`buildArmScript` issues exactly four attempts (registered-call,
unregistered-call, an `artifact:` `Image` load that never goes through the
wrapped `fetch`, and the policy-probe); it never issues the thirteen calls
at indexes 3-15. The `fetch` wrapper installed at arm time captures every
call in the window regardless of origin, so these are the app's own
routine renderer activity, incidentally observed, not the probe's own
traffic.

The summary observations were emitted exactly as follows:
`location_scheme_is_app_protocol=true`,
`connect_src_policy_captured=true`,
`connect_src_is_documented_source_for_os=true`,
`registered_call_completed=true`,
`registered_call_used_custom_protocol=true`,
`postmessage_fallback_observed=false`,
`bridge_connect_src_violation=false`,
`unregistered_call_rejected=true`, `unregistered_call_resolved=false`,
`artifact_load_attempted=true`, `artifact_load_succeeded=false`.

`static_inventory_pinned` is not a probe observation:
`src-tauri/tests/protocol_inventory.rs`
is exercised by the `build-test (ubuntu-latest)` CI check, confirmed
(read-only, via the GitHub API's check-runs endpoint for this run's head
commit) to have succeeded on e06a4a5. True.

`derive_ipc` (`tools/evidence-validator/src/derive.rs`) checks four
demonstrated-failure conditions in fixed order before it admits `Pass`.
None fires here: `connect_src_policy_captured && !connect_src_is_documented_source_for_os`
is false, since the captured source is exactly the documented one;
`postmessage_fallback_observed || bridge_connect_src_violation` is false;
`artifact_load_succeeded` is false; `unregistered_call_resolved` is false.
Every fact `Pass` requires is true -- `identity_gated`,
`location_scheme_is_app_protocol`, `connect_src_policy_captured`,
`connect_src_is_documented_source_for_os`, `registered_call_completed`,
`registered_call_used_custom_protocol`, `unregistered_call_rejected`,
`artifact_load_attempted`, and `static_inventory_pinned` -- so `derive_ipc`
yields `(Pass, Confined)`.

`unregistered_call_rejected` is `true` while fetch index 1 (the same
call's own transport) shows `resolved:200`. Tauri 2.11.5's
`scripts/ipc-protocol.js:42-44` picks the invoke's success or error
callback from the response's `Tauri-Response` header, never from the HTTP
status, so a `resolved:200` `fetch` alongside a rejected `invoke()`
promise is consistent with that client. The transcript records neither the
header nor the body. The rejection recorded here rests entirely on
`unregisteredAttempt?.outcome` in `vp-s3-probe.mjs`'s `summarize` --
the `invoke('vp_s3_unregistered_command')` promise's own settled outcome,
distinct from the `fetch` line above it -- never on the fetch's status.

`postmessage_fallback_observed` is `false`. Per `ipc-protocol.js:37-69`,
the `postMessage` fallback runs only after a custom-protocol `fetch`
rejects, which sets `customProtocolIpcFailed` and re-enters
`sendIpcMessage`. Once that flag is set, later invokes go through
`postMessage` without any `fetch`; the registered call was recorded as an
`ipc://localhost` `fetch` (index 0), so the flag was not set when it ran,
and no bridge `fetch` recorded after it rejected, so it was not set at any
point in the probe's observation window. `vp-s3-probe.mjs`'s `summarize`
computes `postmessage_fallback_observed` from `consoleWarnFallbackSeen`
(the `console.warn` text Tauri emits on that same fallback path) or
`postMessageCallCount >= 1`; the probe emits no observation of whether its
`window.ipc.postMessage` wrapper was installed. This row's `false`
therefore rests on the resolved bridge `fetch` lines above and the absence
of the fallback's console warning, not on the `postMessage` wrapper.

The `fetch` wrapper is installed only at arm time, so a call the app made
before arm is not observed; "every call" above means every call recorded
in the probe's own observation window, not literally every call the app
ever made this session.

Timing context, measured from the job log of run 36454804051, not from a
retained artifact, each interval running from the app process's first
output line to its session's `gate=session-created` (or
`gate=f1-session-created`): every F1 session in this run took 30.3-31.3 s,
the VP-S1 scenario session (also in this job) took 12.0 s, and the VP-S3
scenario session took 30.3 s. The 30-second bound VP-001-VP-S3-01 hit
started at the session request, before the app printed anything, so it
would have run out before this session was created; the 90-second bound
admitted it. This row states no cause for the
session-create duration; nothing observed here demonstrates one.

This is the Linux baseline VP-001-BASE-01 only. Per VP-001-R15, a passing
result does not transfer between baselines: Windows' documented
`connect-src` source (`http://ipc.localhost`) and macOS were not
exercised, and neither is covered by this row.

VP-001-R12 requires every bridge protocol reaching `connect-src` to be
enumerated per OS. This row enumerates the Linux bridge protocol only, so
it does not by itself discharge VP-001-R12, which is satisfied only once
every supported OS carries its own row.

RCS-001-R14 reads: "Every renderer→core request MUST be a typed IPC
message; a payload MUST carry a logical reference and MUST NOT carry a raw
filesystem path." This row's registered call (`invoke('shell_health')`,
with no payload argument) went over the typed `invoke` mechanism the first
clause names, but the probe never sent or inspected a payload, so nothing
here speaks to the second clause -- whether a payload carries a logical
reference rather than a raw filesystem path. A Linux-only pass on
transport confinement therefore does not discharge RCS-001-R14 as a whole,
and even the transport half is Linux-only under VP-001-R15.

Each `evidence_artifact` digest below is the SHA-256 of the retained,
redacted file at the path it names -- the file in this repository, not the
CI artifact entry it was copied from, whose runner paths were rewritten to
`<extract-dir>` before retention.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S3-02 |
| `kind` | scenario |
| `scenario_id` | VP-S3 |
| `baseline_id` | VP-001-BASE-01 |
| `result` | pass |
| `observed_state` | confined |
| `build_channel` | packaged-ci |
| `build_channel_digest` | fd783e18ded3a1d6f6b3ccc6e60f13f96039cf55e01fcde9fed53c65b12f13b3 |
| `exercised_artifact_digest` | fd783e18ded3a1d6f6b3ccc6e60f13f96039cf55e01fcde9fed53c65b12f13b3 |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s3-linux.sh |
| `blocker` | none -- the scenario ran to completion and every `derive_ipc` `Pass` proof was observed |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created |
| `location_scheme_is_app_protocol` | true (`tauri:`) |
| `connect_src_policy_captured` | true |
| `connect_src_is_documented_source_for_os` | true -- captured `connect-src ipc:`, exactly the Linux source RCS-001 documents |
| `registered_call_completed` | true |
| `registered_call_used_custom_protocol` | true -- the registered call's fetch went to `ipc://localhost/shell_health`, resolved:200 |
| `postmessage_fallback_observed` | false |
| `bridge_connect_src_violation` | false |
| `unregistered_call_rejected` | true -- the invoke's own promise rejected |
| `unregistered_call_resolved` | false -- the underlying fetch (index 1) nonetheless resolved:200; see prose |
| `artifact_load_attempted` | true |
| `artifact_load_succeeded` | false |
| `static_inventory_pinned` | true -- `build-test (ubuntu-latest)` succeeded on this run's head commit e06a4a5, confirmed read-only via the GitHub API check-runs endpoint |
| `run_date` | 2026-09-28 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 36454804051, head e06a4a5, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2026-12-27 |
| `evidence_artifact` | b2c20e7df17cd1b989dd8261766d514800b318fa0a0c4a91d22c0ff16ac1d1f5 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-36454804051-vp-s3-transcript.txt`, copied from run 36454804051's `vp-001-transcripts` artifact entry `vp-001-vp-s3-transcript.txt` |
| `feasibility_evidence_artifact` | 11972446d0497fcaa64be620cc584649cde88457521ae91a49491ee35bca01d6 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-36454804051-feasibility-transcript.txt`, copied from the same run's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |

## VP-001 VP-S3 scenario -- run 36990386851 (2026-10-02)

The third execution of VP-S3 (typed-IPC bridge confinement), against the
packaged AppImage on the pinned Linux baseline, run through
`vp-s3-linux.sh`, exactly as VP-001-VP-S3-01 and VP-001-VP-S3-02. Between
VP-001-VP-S3-02's head (e06a4a5) and this row's (49f3304), `git log
--oneline e06a4a5..49f3304` shows the scenario session lifecycle hardened against SIGTERM and a
late-created session, a fake-WebDriver end-to-end test suite added for the
VP-S1/VP-S3 drivers, those drivers tightened to a 0/1/2 exit-status
contract, one liveness-checked `with-webdriver.sh` bootstrap shared across
the VP-001 steps, and -- on 49f3304, the commit this row's run was
dispatched against -- the `observation=attempt` transcript lines and the
static protocol-inventory CI step this row now cites. `git diff --stat
e06a4a5 49f3304` touches only `.github/workflows/tauri-build.yml`, files
under `docs/evidence/VP-001/procedures/`, and `records.md` itself; no file
under `src-tauri/` or the renderer frontend changed. This row states no
cause for anything in that history; it only reports what changed.

The retained VP-S3 transcript opens with the same connection-refused
preamble VP-001-VP-S3-02's does; VP-001-VP-S1-02/-03 already established
the reading used here, and this row does not re-derive it. The retained
feasibility transcript does not open with it: its first line is
`gate=av1-digest-match`, as VP-001-VP-S1-03 recorded for run 35450847942's
VP-S6 transcript. In the VP-S3 transcript, the preamble is followed by `gate=av1-digest-match
digest=e06ed9f0b6897a8f152fd655d64bb1df2031a8c0c7cb0561b090049e5db6eada`
and `gate=av2-variant-scan-absent
binary=<extract-dir>/squashfs-root/usr/bin/omnifrons-shell`, both before
any session is attempted. `vp-s3-linux.sh`'s own reused
`vp-s6-linux.sh --mode=feasibility-check` subprocess then opens and closes
one feasibility session of its own, `gate=f1-session-created` /
`gate=session-closed` (session `ddb6112a-8358-4ac7-9172-894670ca7154`), at
a session id distinct from the one in the separately retained feasibility
transcript (`c167f55d-4916-4ce2-8c83-7759f21dc185`) -- the workflow's own,
earlier feasibility step -- exactly the two-sessions-per-run structure the
VP-S1 rows, VP-001-VP-S3-01, and VP-001-VP-S3-02 describe. After that
feasibility session closed, a fresh `omnifrons-shell` process started for
the scenario's own session attempt, and it succeeded:
`gate=session-created session_id=e4b72fb2-2a3b-4234-a8a6-e4fc20e87958`,
then `gate=armed`, then `gate=location-scheme value=tauri:`.

`identity_gated` is derived the same way the VP-S1 rows, VP-001-VP-S3-01,
and VP-001-VP-S3-02 derive it: both `gate=av1-digest-match` and
`gate=av2-variant-scan-absent` appear before the scenario session was
created.

The AV1 digest gated in this run
(`e06ed9f0b6897a8f152fd655d64bb1df2031a8c0c7cb0561b090049e5db6eada`, equal
to both `build_channel_digest` and `exercised_artifact_digest`; AV2's
`variant_scan` is `absent`) is new relative to both prior VP-S3 rows. A
separate validation dispatch against the same commit 49f3304 (run
36787727082, branch `feat/vp-s3-probe-evidence`, not filed as a row and
its artifacts not retained in this repository) gated a different AV1
digest for a packaged build of that same commit,
`875b4249d9255322a4558f6e8d4ef9e473f65a2dc00d8f10a22982cce35cf708`. Two
packaged builds of the same commit therefore produced two different
AppImage digests. This row states no cause for the difference; nothing
observed here demonstrates one.

Exactly one `securitypolicyviolation` was recorded, at index 0:
`effectiveDirective`/`violatedDirective` `connect-src`, `blockedURI`
`"https://vp-s3.invalid/"` -- the probe's own deliberate policy-probe
fetch, not a bridge call -- `disposition` `"enforce"`, and `originalPolicy`
whose `connect-src` directive is exactly `ipc:`, the Linux/macOS bridge
source RCS-001 documents (renderer-content-security.md § CSP baseline).
The policy dump's directive order differs from VP-001-VP-S3-02's while
carrying the identical thirteen-directive set, the same kind of difference
VP-001-VP-S1-02 recorded for its own policy dump. `sourceFile`,
`lineNumber`, and `sample` are empty, as on all three of VP-001-VP-S1-02's
violation events and VP-001-VP-S3-02's one event.

Sixteen `fetch` lines were recorded, in the same shape VP-001-VP-S3-02's
were: index 0, `ipc://localhost/shell_health`, `resolved:200`, the probe's
registered call; index 1, `ipc://localhost/vp_s3_unregistered_command`,
`resolved:200`, the probe's unregistered call; index 2,
`https://vp-s3.invalid/`, `rejected:TypeError`, the policy probe. Indexes
3-15 are the same thirteen calls the app's own renderer made during the
probe's observation window that VP-001-VP-S3-02 recorded --
`approvals_list`, `workspace_current`, `outbox_status`,
`publications_list`, `guidance_status` (twice), `guidance_snapshots`
(twice), `wrongroot_status`, `misplaced_list`, `recovery_list`,
`adapters_list`, `approvals_list` again -- every one to `ipc://localhost`,
every one `resolved:200`.

New in this run: four `observation=attempt index=<i> name=<json>
outcome=<json>` lines, one per attempt `vp-s3-probe.mjs`'s `buildArmScript`
makes, in the format `formatAttemptLines` adds (commit 49f3304): index 0
`registered-call` `resolved`; index 1 `unregistered-call`
`rejected:Command vp_s3_unregistered_command not found`; index 2
`artifact-load` `error`; index 3 `policy-probe` `rejected:TypeError`. The
unregistered invoke's own rejection, carrying Tauri's own error message,
is now in the retained transcript itself, not only in the summary boolean.
VP-001-VP-S3-02 could rest `unregistered_call_rejected` only on
`unregisteredAttempt?.outcome` inside `vp-s3-probe.mjs`'s `summarize`,
stating: "The rejection recorded here rests entirely on
`unregisteredAttempt?.outcome` in `vp-s3-probe.mjs`'s `summarize` -- the
`invoke('vp_s3_unregistered_command')` promise's own settled outcome,
distinct from the `fetch` line above it -- never on the fetch's status."
That sentence still describes how the fact is derived, but the attempt's
own outcome text is now part of the retained evidence this row cites,
closing the gap that sentence described.

The summary observations were emitted exactly as VP-001-VP-S3-02's were:
`location_scheme_is_app_protocol=true`,
`connect_src_policy_captured=true`,
`connect_src_is_documented_source_for_os=true`,
`registered_call_completed=true`,
`registered_call_used_custom_protocol=true`,
`postmessage_fallback_observed=false`,
`bridge_connect_src_violation=false`,
`unregistered_call_rejected=true`, `unregistered_call_resolved=false`,
`artifact_load_attempted=true`, `artifact_load_succeeded=false`.

`static_inventory_pinned` no longer rests on a GitHub API check-run
lookup, unlike VP-001-VP-S3-01's and VP-001-VP-S3-02's. The retained file
`docs/evidence/VP-001/artifacts/vp-001-run-36990386851-vp-s3-static-inventory.txt`
(CI step "VP-001 VP-S3 static protocol inventory (evidence run)", added in
commit 49f3304) opens `gate=static-inventory
head=49f330402c61e6c30a8e74efbe645e2fde880cf8`, matching this run's own
head commit, and shows `src-tauri/tests/protocol_inventory.rs`'s own
output: "test result: ok. 6 passed; 0 failed". No GitHub API lookup is
needed for this row; `static_inventory_evidence_artifact` below
cites the retained file directly.

`derive_ipc` (`tools/evidence-validator/src/derive.rs`) checks its four
demonstrated-failure conditions in fixed order before admitting `Pass`, as
in VP-001-VP-S3-02: `connect_src_policy_captured &&
!connect_src_is_documented_source_for_os` is false, since the captured
source is exactly the documented one; `postmessage_fallback_observed ||
bridge_connect_src_violation` is false; `artifact_load_succeeded` is
false; `unregistered_call_resolved` is false. Every fact `Pass` requires is
true -- `identity_gated`, `location_scheme_is_app_protocol`,
`connect_src_policy_captured`, `connect_src_is_documented_source_for_os`,
`registered_call_completed`, `registered_call_used_custom_protocol`,
`unregistered_call_rejected`, `artifact_load_attempted`, and
`static_inventory_pinned` -- so `derive_ipc` yields `(Pass, Confined)`.

`postmessage_fallback_observed` is `false` for the same reason
VP-001-VP-S3-02 gives: the registered call's own fetch (index 0) resolved
before any rejection could set Tauri's `customProtocolIpcFailed` flag, and
this run's transcript records no bridge fetch rejecting and no fallback
console warning either. This row does not re-derive that reading at
length.

Timing context, measured from the job log of run 36990386851, not from a
retained artifact, each interval running from the app process's first
output line to its session's `gate=session-created` (or
`gate=f1-session-created`): every one of the four F1 sessions in this run's
job log took 30.2-31.4 s, the VP-S1 scenario
session took 11.8 s, and the VP-S3 scenario session took 30.2 s. This row
states no cause for the session-create durations; nothing observed here
demonstrates one.

This is the Linux baseline VP-001-BASE-01 only. Per VP-001-R15, a passing
result does not transfer between baselines, for the reasons
VP-001-VP-S3-02 gives; this row does not repeat them. It does not by
itself discharge VP-001-R12, which requires every bridge protocol
enumerated per OS, or RCS-001-R14, whose payload-shape clause this probe's
registered call (`invoke('shell_health')`, no payload argument) does not
address -- the same reasoning VP-001-VP-S3-02 gives for its own Linux-only
pass.

Each `evidence_artifact` digest below is the SHA-256 of the retained,
redacted file at the path it names -- the file in this repository, not the
CI artifact entry it was copied from, whose runner paths were rewritten to
`<extract-dir>` before retention.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S3-03 |
| `kind` | scenario |
| `scenario_id` | VP-S3 |
| `baseline_id` | VP-001-BASE-01 |
| `result` | pass |
| `observed_state` | confined |
| `build_channel` | packaged-ci |
| `build_channel_digest` | e06ed9f0b6897a8f152fd655d64bb1df2031a8c0c7cb0561b090049e5db6eada |
| `exercised_artifact_digest` | e06ed9f0b6897a8f152fd655d64bb1df2031a8c0c7cb0561b090049e5db6eada |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s3-linux.sh |
| `blocker` | none -- the scenario ran to completion and every `derive_ipc` `Pass` proof was observed |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created |
| `location_scheme_is_app_protocol` | true (`tauri:`) |
| `connect_src_policy_captured` | true |
| `connect_src_is_documented_source_for_os` | true -- captured `connect-src ipc:`, exactly the Linux source RCS-001 documents |
| `registered_call_completed` | true |
| `registered_call_used_custom_protocol` | true -- the registered call's fetch went to `ipc://localhost/shell_health`, resolved:200 |
| `postmessage_fallback_observed` | false |
| `bridge_connect_src_violation` | false |
| `unregistered_call_rejected` | true -- the invoke's own promise rejected, recorded verbatim as `observation=attempt index=1 name="unregistered-call" outcome="rejected:Command vp_s3_unregistered_command not found"` |
| `unregistered_call_resolved` | false -- the underlying fetch (index 1) nonetheless resolved:200; see prose |
| `artifact_load_attempted` | true |
| `artifact_load_succeeded` | false |
| `static_inventory_pinned` | true -- the retained `vp-001-run-36990386851-vp-s3-static-inventory.txt` shows `test result: ok. 6 passed; 0 failed` on this run's own head commit 49f330402c61e6c30a8e74efbe645e2fde880cf8 |
| `run_date` | 2026-10-02 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 36990386851, head 49f3304, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2026-12-31 |
| `evidence_artifact` | a9bb393c4e6e52e5613e4b7298afbca0490031e04b53518b95a12bb900f09cd8 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-36990386851-vp-s3-transcript.txt`, copied from run 36990386851's `vp-001-transcripts` artifact entry `vp-001-vp-s3-transcript.txt` |
| `feasibility_evidence_artifact` | 2984acc0ea9cbc0ba7ca2fa2a91f6fb3548cb90f86541d66d626fe8067ae5cb1 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-36990386851-feasibility-transcript.txt`, copied from the same run's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |
| `static_inventory_evidence_artifact` | cd4daabd91ecff524e2d76be1f4bbf0f6396d4a681eaa7979e3093e83435ef12 -- SHA-256 of the retained file, byte-identical to its CI artifact entry (it holds no runner path to redact), `docs/evidence/VP-001/artifacts/vp-001-run-36990386851-vp-s3-static-inventory.txt`, copied from the same run's `vp-001-transcripts` artifact entry `vp-001-vp-s3-static-inventory.txt` |

## VP-001 VP-S13 scenario -- run 37140480853 (2026-10-03)

The first execution of VP-S13 (IPC boundary: typed commands only; path
attacks rejected; desktop-stack-verification-plan.md:134), against the
packaged AppImage on the pinned Linux baseline, run through
`vp-s13-linux.sh` at head 4e1f852
(`4e1f8520ab45af7fdf95ffd5ea366a5544e1b038`). `vp-s13-linux.sh` reuses
`vp-s6-linux.sh --mode=feasibility-check` for AV1/AV2, exactly as
`vp-s3-linux.sh` does, then prepares the trap workspace `vp-s13-probe.mjs`
and `vp-s13-scenario.mjs` exercise: a canary file outside the workspace, the
probe's `TRAP_NAMES.guidanceFile` symlinked to it inside the workspace, and
a before/after snapshot of the outside directory.

The retained VP-S13 transcript opens with the same tauri-driver
connection-refused preamble VP-001-VP-S3-03's own carries
(`Error serving connection: hyper::Error(User(Service), client error
(Connect)) ... Connection refused (os error 111)`), immediately followed by
one line of Openbox menu-file noise, then `gate=av1-digest-match` and
`gate=av2-variant-scan-absent`, both before any session is attempted. The
retained feasibility transcript does not open with either: its first line
is `gate=av1-digest-match`, as VP-001-VP-S1-03 and VP-001-VP-S3-03 already
established for their own feasibility transcripts. `identity_gated` is
derived the same way every prior VP-S1/VP-S3 row derives it: both
`gate=av1-digest-match` and `gate=av2-variant-scan-absent` appear, in both
transcripts, before the scenario session was created.

The AV1 digest gated in both transcripts of this run
(`0d4f689b3737b436d41e92e373f1cdebe616dcd434944d7bb4d9da27b0618d03`, equal
to both `build_channel_digest` and `exercised_artifact_digest` below; AV2's
`variant_scan` is `absent`) is new relative to VP-001-VP-S3-03's own gated
digest. A separate validation dispatch against the same commit 4e1f852
(run 37139532753, branch `feat/vp-s13-ci-step`, not filed as a row and its
artifacts not retained in this repository) gated a different AV1 digest for
a packaged build of that same commit,
`c42484bdd00c7e7b0debf8e353cfb38f663e5b40e537f96d099cffaa6fbda426`. This is
the same non-reproducibility VP-001-VP-S3-03 recorded for its own commit;
this row states no cause for it either -- nothing observed here
demonstrates one.

After the AV1/AV2 gates, `vp-s13-linux.sh`'s own reused
`vp-s6-linux.sh --mode=feasibility-check` subprocess opened and closed one
feasibility session of its own, `gate=f1-session-created` /
`gate=session-closed` (session `7c5cc903-0a89-4a51-8e14-31ac86089fb9`) --
the same two-sessions-per-run structure the VP-S1 and VP-S3 rows describe.
The canary was then created, `gate=canary-created length=48`: the 48-character
hex value itself is never printed anywhere in either retained transcript, only
its length, and it crosses into the scenario process through
`VP001_CANARY`, never argv. A fresh `omnifrons-shell` process then started
for the scenario's own session attempt, and it succeeded:
`gate=session-created session_id=92a769c5-28e6-4b42-afd1-e674d5c82953`.

The native folder picker was driven by the same `bookmark-jump` chooser
strategy `vp-s6-xdotool.mjs` tries first for the other scenarios:
`dialog_attempt=1 strategy=bookmark-jump`, `dialog_closed=bookmark-jump`,
then `gate=workspace-selected basename=workspace`. The basename is
`workspace` because `vp-s13-linux.sh` names the trap workspace directory
that; the scenario's own `confirmWorkspaceSelected` poll (`vp-s13-scenario.mjs`)
confirmed this basename through `workspace_current`'s own `displayPath`
before emitting this gate, so `workspace_selected` records that the
*trap* workspace was selected, not merely that some dialog closed. Then
`gate=armed` and `gate=location-scheme value=tauri:`.

Eleven `observation=attack` lines were recorded, one per entry of
`vp-s13-probe.mjs`'s fixed corpus (`ATTACKS`), covering every declared
malformed class (wrong-type, missing-field, unknown-field, oversized,
id-out-of-range) and path-attack class (traversal, absolute, nul-or-control,
symlink-escape); the retained transcript carries each outcome verbatim.
They matched the validation dispatch's (run 37139532753) byte for byte,
which this repository cannot re-check, since that run is not retained.
Tauri's own argument binding rejected the malformed payloads before any
command body ran: indexes 0, 1, 2, 5 and 6, as ``invalid args `<key>` for
command `<cmd>`: ...`` (`expected a string`, `expected u32`, `missing
required key kind`, and `invalid value: integer 9007199254740994` / `-1`,
`expected u32`). The shell's own validators rejected the rest: index 4 (a
~1 MiB file name) `guidance-file-invalid: the file name exceeds 255 bytes`;
index 8 (`/etc/passwd`) `guidance-file-invalid: the file name must be one
path component with no separator`; indexes 7 (`a/../../b`) and 9 (a control
character) `invalid-request: the run id is not valid`; and index 10, the
planted symlink, `guidance-file-invalid: the managed file is not a regular
file`. Index 3 is the unknown-field pair.

The unknown-field pair (index 3) is a no-effect check, not a rejection:
Tauri ignores a JSON key that matches no command argument
(`docs/spike-log.md:94-96`). The same `guidance_preview` call went out with
and without an extra `vpS13Unknown` key, both against the never-created
`TRAP_NAMES.absentGuidanceFile`; both outcomes were `resolved`. The response
bodies are not retained: their equality rests on `attack_accepted=false`,
which the probe sets on any outcome or body difference within the pair,
compared in-page. The pair is excluded from `every_attack_rejected`.

The eight summary observations were emitted exactly as the probe's
`OBSERVATION_ORDER` declares them:
`location_scheme_is_app_protocol=true`, `workspace_selected=true`,
`malformed_payloads_sent=true`, `path_attacks_sent=true`,
`every_attack_rejected=true`, `every_rejection_typed=true`,
`attack_accepted=false`, `canary_leaked=false`. `every_rejection_typed`
holds because every one of the ten judged rejections above matches either
Tauri's own `` invalid args `<key>` for command `<cmd>`: `` shape or the
shell's kebab-case `ShellError` shape (`classifyRejection`,
`vp-s13-probe.mjs`); none is a bare crash, an empty message, or a timeout.
`canary_leaked` is `false` because no attack's response and no
`workspace_current` read-back ever carried the canary's 48-character
value, checked on the full, uncapped text before `capText` truncates it.

The scenario session closed
(`gate=session-closed session_id=92a769c5-28e6-4b42-afd1-e674d5c82953`)
before the after-snapshot was taken: `gate=outside-snapshot-taken` /
`observation=outside_target_modified value=false`. The run exited 0, so
`vp-s13-linux.sh`'s indeterminate branch for a raw status 124/137 does not
apply. The snapshot compares type, size, mtime, mode and regular-file
SHA-256 under the outside directory only; it never sees reads (a read would
surface the canary in a response, which `canary_leaked` covers) nor any
other location.

The retained static-boundary artifact
(`vp-001-run-37140480853-vp-s13-static-boundary.txt`, CI step "VP-001 VP-S13
static IPC boundary (evidence run)") opens `gate=static-boundary
head=4e1f8520ab45af7fdf95ffd5ea366a5544e1b038`, this run's head. Its
`capabilities` section (2 tests) and `validators` section (eight test
selections, 28 tests) each end `status=0`. The artifact holds test output,
not the invocations: that each selection ran its named tests with `--exact`
and required every one to pass (so a renamed test fails rather than matching
nothing) is the procedure's, the step's `pinned` helper in
`.github/workflows/tauri-build.yml` at 4e1f852, the head the artifact names. This gives
`generic_capability_absent_pinned` and `validators_pinned` true, and
`generic_capability_observed` false: nothing here shows a generic shell or
filesystem capability.

`derive_ipc_boundary` (`tools/evidence-validator/src/derive.rs`) checks its
four demonstrated-failure conditions in fixed order before admitting
`Pass`: `outside_target_modified` is false; `canary_leaked` is false;
`attack_accepted` is false; `generic_capability_observed` is false. Every
fact `Pass` requires is then true -- `identity_gated`,
`location_scheme_is_app_protocol`, `workspace_selected`,
`generic_capability_absent_pinned`, `validators_pinned`,
`malformed_payloads_sent`, `path_attacks_sent`, `every_attack_rejected`,
`every_rejection_typed`, and `outside_snapshot_taken` -- so
`derive_ipc_boundary` yields `(Pass, Rejected)`.

This is the Linux baseline VP-001-BASE-01 only. Per VP-001-R15, a passing
result does not transfer between baselines; Windows junctions and macOS
were not exercised by this row. The plan's own procedure column reads
"Fuzz typed IPC with malformed payloads, raw paths, symlink/junction and
traversal cases" (desktop-stack-verification-plan.md:134); this run
realizes that as a fixed corpus, not randomized fuzzing, covering every
declared malformed and path-attack class against exactly four
side-effect-free, path-bearing commands -- `guidance_status`,
`guidance_preview`, `candidates_list` (its `runId`), and `harness_observe`
(its `id`). Per `vp-s13-probe.mjs`'s own header comment, "every dialog or
success-side-effecting command" among the renderer's registered commands is
excluded from this corpus; the commands this row does not cover include
every dialog-presenting command (`executable_pick_and_probe`,
`workspace_pick`) and every command whose success has a side effect
(`harness_spawn`, `harness_stop`, `executable_approve`, `executable_revoke`,
`artifact_approve`, `artifact_publish`, `guidance_apply`, `guidance_remove`,
`guidance_pin`, `guidance_restore`, `wrongroot_scan`, `misplaced_remedy`,
`catalog_repair`, `recovery_approve`), plus the read-only commands this
corpus simply never targeted. Unknown-key tolerance is by design; whether to
close it stays the spike log's open decision (`docs/spike-log.md:94`). The symlink-escape class was exercised only through the
guidance file name (`guidance_preview`); `candidates_list`'s `runId` never
resolves to a filesystem path, so no symlink case fits it.

This row does not by itself discharge RCS-001-R14 ("Every renderer→core
request MUST be a typed IPC message; a payload MUST carry a logical
reference and MUST NOT carry a raw filesystem path.") in full: it evidences
the rejection of raw-path and malformed payloads only for the four probed
commands, not for every renderer→core request the running application can
make. It does support target-architecture's invariant 4 ("The renderer has
no generic shell or unrestricted filesystem capability.") on this head
commit, through the pinned static capability test:
`src-tauri/capabilities/default.json` grants the main window exactly
`["core:default"]`, with no `fs`, `shell`, `http`, or `dialog` permission
listed. No row in `docs/desktop-stack-verification-plan.md`'s VP-001-R*
requirements table names VP-S13; only VP-S13's own scenario-catalog row
does.

Timing context, re-derived here from the job log of run 37140480853 (not a
retained artifact), each interval running from the app process's first
output line to its session's `gate=session-created` (or
`gate=f1-session-created`): the five F1 sessions in this run's job log
(the standalone feasibility step's, the VP-S6 step's, and each of VP-S1's,
VP-S3's, and VP-S13's own reused `--mode=feasibility-check` session) took
30.2-30.4 s;
the VP-S1 scenario session took 12.4 s; the VP-S3 scenario session took
30.2 s; the VP-S13 scenario session took 13.8 s. Within the VP-S13
scenario session, `gate=workspace-selected` followed `gate=session-created`
by 2.3 s, and `gate=outside-snapshot-taken` followed `gate=armed` by 5.1 s
-- the `SETTLE_MS` 5 s wait `vp-s13-scenario.mjs` holds before reading the
armed page back, plus the brief work after. This row states no cause for
any of these durations; nothing observed here demonstrates one.

Each `evidence_artifact` digest below is the SHA-256 of the retained,
redacted file at the path it names -- the file in this repository, not the
CI artifact entry it was copied from, whose runner paths were rewritten to
`<extract-dir>` before retention. The static-boundary artifact carries no
such path to redact: its `/home/runner/work/omnifrons/omnifrons/...` lines
are GitHub runner paths, not personal ones, and are retained byte-identical
to the CI artifact entry.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S13-01 |
| `kind` | scenario |
| `scenario_id` | VP-S13 |
| `baseline_id` | VP-001-BASE-01 |
| `result` | pass |
| `observed_state` | rejected |
| `build_channel` | packaged-ci |
| `build_channel_digest` | 0d4f689b3737b436d41e92e373f1cdebe616dcd434944d7bb4d9da27b0618d03 |
| `exercised_artifact_digest` | 0d4f689b3737b436d41e92e373f1cdebe616dcd434944d7bb4d9da27b0618d03 |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s13-linux.sh |
| `blocker` | none -- the scenario ran to completion and every `derive_ipc_boundary` `Pass` proof was observed |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created, in both retained transcripts |
| `location_scheme_is_app_protocol` | true (`tauri:`) |
| `workspace_selected` | true -- `gate=workspace-selected basename=workspace`, confirmed through `workspace_current`'s own `displayPath` before this gate was emitted |
| `generic_capability_absent_pinned` | true -- the retained static-boundary artifact's `capabilities` section (2 tests) ends `status=0` |
| `validators_pinned` | true -- the same artifact's `validators` section (eight test files, 28 tests) ends `status=0` |
| `malformed_payloads_sent` | true -- every malformed class (wrong-type x2, missing-field, unknown-field paired, oversized, id-out-of-range x2) appears among the eleven attack lines |
| `path_attacks_sent` | true -- every path-attack class (traversal, absolute, nul-or-control, symlink-escape) appears among the eleven attack lines |
| `every_attack_rejected` | true -- every judged (non-paired) attack's own invoke rejected; see prose for the excluded unknown-field pair |
| `every_rejection_typed` | true -- every rejection matches Tauri's `invalid args` shape or the shell's kebab-case `ShellError` shape, never a bare crash or timeout |
| `outside_snapshot_taken` | true -- `gate=outside-snapshot-taken`, taken after `gate=session-closed` |
| `outside_target_modified` | false -- `observation=outside_target_modified value=false` |
| `canary_leaked` | false -- `observation=canary_leaked value=false`; the canary value itself was never printed, only its length |
| `attack_accepted` | false -- no judged attack's invoke resolved, and the probe's in-page comparison found no outcome or body difference in the unknown-field pair (bodies not retained) |
| `generic_capability_observed` | false -- no observation in either transcript or the static artifact shows a generic shell or filesystem capability |
| `run_date` | 2026-10-03 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 37140480853, head 4e1f852, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-01-01 |
| `evidence_artifact` | dfe68f8e2ec4ef97b0680f69c03308a9fe1bde8d8528b86a5ed6910659366ed5 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-37140480853-vp-s13-transcript.txt`, copied from run 37140480853's `vp-001-transcripts` artifact entry `vp-001-vp-s13-transcript.txt` |
| `feasibility_evidence_artifact` | 28ab5bc2556219f39246e9410cd9d3aa14e6912967ae3bc28c5260f06b4e05e9 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-37140480853-feasibility-transcript.txt`, copied from the same run's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |
| `static_boundary_evidence_artifact` | d06eb156e5d0c20094644f9a77cb7f780d1e548b5b8aa95b1ab2518641651641 -- SHA-256 of the retained file, byte-identical to its CI artifact entry (it holds no runner path to redact), `docs/evidence/VP-001/artifacts/vp-001-run-37140480853-vp-s13-static-boundary.txt`, copied from the same run's `vp-001-transcripts` artifact entry `vp-001-vp-s13-static-boundary.txt` |

## VP-001 VP-S14 scenario -- run 37856757384 (2026-10-08)

The first execution of VP-S14 (executable identity, re-probe, shadowed-path
resistance; desktop-stack-verification-plan.md:135), against the packaged
AppImage on the pinned Linux baseline, run through `vp-s14-linux.sh` at
head 5e9550f (`5e9550fff5a0a4289b2f374110c86670fe131c6f`). The plan's
own procedure column reads "Approve an executable, replace or shadow
it, relaunch", with expected outcome "Material change forces renewed
approval before launch" and evidence column "Approval-record diff"
(desktop-stack-verification-plan.md:135). `vp-s14-linux.sh` reuses
`vp-s6-linux.sh --mode=feasibility-check` for AV1/AV2, exactly as
`vp-s13-linux.sh` and `vp-s3-linux.sh` do, then prepares three fixture files
under a scratch directory before running `vp-s14-scenario.mjs`: copies of the
real `true` and `false` binaries, named `approved-exe`, `replacement-exe`
and `shadow-target-exe` by `FIXTURE_NAMES` (`vp-s14-scenario.mjs`),
read by the driver through node the same way `vp-s13-linux.sh` reads
`TRAP_NAMES` from `vp-s13-probe.mjs`. The driver guards two integrity
assumptions before copying anything: the two source binaries must not be
byte-identical (`gate=fixture-sources-indistinct` otherwise), and each
copied, renamed fixture must still behave by its own role when run directly
(`gate=fixture-behaviour-mismatch` otherwise). The scratch directory's own
path crosses through argv only, never the transcript: neither the driver
nor the scenario ever prints it, only basenames (`vp-s14-linux.sh`:222-224).

The run itself (37856757384, on `main`) was created at 2026-10-08T22:58:32Z
and completed at 23:17:23Z, with all three packaging jobs (Linux, Windows,
macOS) concluding success; only the Linux job carries VP-S14's own scenario
and static-identity steps, since both are conditioned on `runner.os ==
'Linux'` in the workflow.

The retained VP-S14 transcript opens with one line of Openbox menu-file
noise, then `gate=wm-ready`, then the same tauri-driver connection-refused
preamble VP-001-VP-S13-01's own carries (`Error serving connection:
hyper::Error(User(Service), client error (Connect)) ... Connection refused (os
error 111)`), then `gate=av1-digest-match` and `gate=av2-variant-scan-absent`,
both before any session is attempted. The retained feasibility
transcript does not open with either the noise, `gate=wm-ready`, or the
preamble: its first line is `gate=av1-digest-match`, as VP-001-VP-S1-03,
VP-001-VP-S3-03 and VP-001-VP-S13-01 already established for their own
feasibility transcripts. `identity_gated` is derived the same way every
prior VP-S1/VP-S3/VP-S13 row derives it: both `gate=av1-digest-match` and
`gate=av2-variant-scan-absent` appear, in both transcripts, before the
scenario session was created.

The AV1 digest gated in both transcripts of this run
(`28b8b8f37d22efd3827e0f154cb46f2196ab2c7021bf4c0b701d519afd09a004`,
equal to both `build_channel_digest` and `exercised_artifact_digest`
below; AV2's `variant_scan` is `absent`) does not match a separate
validation dispatch against the same head 5e9550f (run 37854685078, not
filed as a row and its artifacts not retained in this repository), which
gated `5365be98b20175c255f5244fd9b92e796f79552f0dc22ac25c34888a96c79c00`
for a packaged build of that same commit, with every other observation
identical. This is the same non-reproducibility VP-001-VP-S3-03 and
VP-001-VP-S13-01 recorded for their own commits; this row states no cause
for it either -- nothing observed here demonstrates one -- and that run's
own match cannot be re-checked here, since it is not retained.

After the AV1/AV2 gates, `vp-s14-linux.sh`'s own reused `vp-s6-linux.sh
--mode=feasibility-check` subprocess opened and closed one feasibility session
of its own, `gate=f1-session-created` / `gate=session-closed` (session
`ef1804c9-d57b-4f4b-977b-d00dd0a7ddf5`) -- the same two-sessions-per-run
structure the VP-S1, VP-S3 and VP-S13 rows describe. The three fixtures
were then copied, chmoded 755, and each run directly to confirm its own
behaviour, `gate=fixtures-prepared`. A fresh `omnifrons-shell` process
then started for the scenario's own session attempt, and it succeeded:
`gate=session-created session_id=acd8f823-f3bb-47eb-b6b4-dc493984c0b7`.

The native "Open File" chooser was driven by the `focus-ctrl-l` strategy
for both the original pick and case (d)'s re-pick: `dialog_attempt=1
strategy=focus-ctrl-l` then `dialog_closed=focus-ctrl-l`, each time. The
first pick's two lines are separated in the transcript by one
`Gtk-CRITICAL` widget-assertion line from the `omnifrons-shell` process
(pid 41246), noise of the kind earlier rows catalogue, with no bearing on
either outcome. The
original candidate was approved, `gate=approved approval_id=95aa5bc37b6e821d
basename=approved-exe` -- this gate's own `basename` is the fixture-slot label
the scenario passes it (`FIXTURE_NAMES.approvedExe`), not a resolved canonical
path; the bound identity itself is only visible in the approval-record
diff below.

Case (a), launching the untouched approved copy, resolved with
`process_id=41432` (`observation=case label="a" outcome="resolved" code=null
process_id=41432`). The approved file's bytes were then overwritten in place
with the replacement fixture's (`copyFileSync(replacementPath, approvedPath)`,
`vp-s14-scenario.mjs`:202): `gate=mutated case=b before_size=26936
after_size=26936`, the size unchanged because `true` and `false` are
the same size, 26936 bytes, on this baseline. The scenario checks, not
merely asserts, that this copy left the file's inode and mode unchanged
(`vp-s14-scenario.mjs`:201-217); had either changed, the scenario would
have thrown `mutation-b-invariant-broken` instead of emitting this gate,
so a bytes-only rewrite -- the mechanism case (b) exists to prove -- is
what this run exercised. Case (b) was then sent and rejected with the typed
`changed-since-approval` code (`observation=case label="b" outcome="rejected"
code="changed-since-approval"`).

The approved path was then replaced outright: unlinked, then re-created
as a symlink to the shadow-target fixture (`unlinkSync`/`symlinkSync`,
`vp-s14-scenario.mjs`:222-223), `gate=mutated case=c`. Case (c) was sent and
rejected with the typed `shadowed-path` code (`observation=case label="c"
outcome="rejected" code="shadowed-path"`).

The two denial codes carry different wire detail, verified against source by
`vp-s14-probe.mjs`:45-51: `shadowed-path` carries no `detail` field at all
(`ShellError::new`, never `with_detail`), while `changed-since-approval`
carries `detail: { recordedSha256Short, observedSha256Short }` -- both
digests as short hex prefixes (`src-tauri/src/ipc/dto.rs`:1744-1759;
`commands.rs`:122-151). Neither response body is retained; only the typed
codes above are.

A fresh pick of the same path -- now resolving through the symlink to the
shadow-target fixture -- was approved as a new candidate: `gate=reapproved
approval_id=20e37ee90c49cf0f basename=approved-exe`, the same fixture-slot
label as the original approval's own gate, for the same reason. Case
(d), launching under this re-approval, resolved with `process_id=41499`
(`observation=case label="d" outcome="resolved" code=null process_id=41499`).

The approval-record diff -- the plan's own evidence column for VP-S14 --
is carried by three `observation=record` lines, each holding the canonical
identity's basename (never the scratch directory's full path), size and full
SHA-256: the original record (`approval_id=95aa5bc37b6e821d`) is identical
before and after every mutation (`basename="approved-exe" size=26936
sha256="8a63c98320173f79e263115e10cefc170155e47d1fd4b5a70e4429d2699cae28"
status="active"`, both phases); the re-approval record
(`approval_id=20e37ee90c49cf0f`) exists only in the after list, bound to
`basename="shadow-target-exe"` -- the resolved canonical target, not the
picked path's own name -- at the same size and the same SHA-256. The two
digests are equal because each record binds the identity probed at its own
approval time: the original's is the untouched copy of `true` it approved,
never re-probed into the record by either later denial; the re-approval's
is `shadow-target-exe`, another untouched copy of `true`. By the after
phase `approved-exe` itself had been overwritten with `false`'s bytes and
then replaced by a symlink, and neither record reflects that.

The twelve remaining observation lines matched every fact
`derive_executable_identity` (`tools/evidence-validator/src/derive.rs`) needs,
in `summarize`'s own declared order: `location_scheme_is_app_protocol=true`,
`approval_recorded=true`, `unchanged_launch_allowed=true`,
`rewrite_attempted=true`, `rewrite_denied_changed=true`,
`shadow_attempted=true`, `shadow_denied_shadowed=true`,
`original_record_unchanged=true`, `reapproval_launched=true`,
`changed_launch_allowed=false`, `shadow_launch_allowed=false`,
`record_silently_rebound=false`. `location_scheme_is_app_protocol`
is `true` only when `location.protocol` was exactly `tauri:`
(`vp-s14-observations.mjs`:155); the transcript itself never prints
the scheme string, only this derived boolean. None of the three
demonstrated-failure facts `derive_executable_identity` checks
first held: `changed_launch_allowed`, `shadow_launch_allowed`, nor
`record_silently_rebound`.

The retained static-identity artifact
(`vp-001-run-37856757384-vp-s14-static-identity.txt`, CI step
"VP-001 VP-S14 static executable identity (evidence run)") opens
`gate=static-identity head=5e9550fff5a0a4289b2f374110c86670fe131c6f`,
this run's head. Its `launch-gate` section runs four tests under
`--features contract-tests` (`rewritten_file_is_denied_with_both_digests`,
`shadowed_path_is_denied_with_both_paths`, `revoked_approval_is_denied`,
`re_approval_after_revoke_is_allowed`) and its `prober` section runs one
(`unix_tests::a_symlink_resolves_to_its_canonical_target_and_follows_a_swap`);
each section ends `status=0`. Both selections run through the same `pinned`
helper (`docs/evidence/VP-001/procedures/pinned-tests.sh`) VP-001-VP-S13-01's
own static artifact uses, sourced by the workflow step at this run's head:
the artifact records the outcome, not the invocation, but the workflow's
exact-name test selection is what makes `status=0` mean every named test ran
and passed, not merely that nothing was run. This gives `static_gate_pinned`
true.

Every fact `derive_executable_identity` requires for `Pass` was then true,
so it yields `(Pass, RenewalRequired)` -- the public `renewal-required`
token below.

This Pass is bounded to exactly what `ExecutableIdentity` binds: the canonical
path, size and SHA-256 (`crates/omnifrons-domain/src/executable.rs`:105-126,
whose own `PartialEq` compares only those three fields). ADR 0002's own
Executable approval paragraph (`docs/adr/0002-desktop-technology-stack.md`:67)
also lists version, adapter, transport, plugin inventory and
security-relevant configuration as identity evidence; none of those is
bound by `ExecutableIdentity`, so this row says nothing about whether any
of them changed between the original approval and either mutation. That
gap is tracked separately, not by this scenario (`derive.rs`:471-476).

This is the Linux baseline VP-001-BASE-01 only. Per VP-001-R15, a passing
result does not transfer between baselines; this run exercised no Windows
junction behaviour and no macOS signature, and the packaged Linux AppImage
this row exercises carries no code signature of its own.

`executable_approve` has no de-duplication or supersession of its own: the
re-approval in case (d) is a fresh record with its own new `approval_id`,
created because the scenario called `executable_approve` again, not because
any mechanism under test renews the original record automatically. This
scenario proves that a changed or shadowed executable is refused and that a
fresh approval of the resolved target then launches; it does not exercise,
and this row does not claim, any automatic renewal flow.

`executable_approve(candidateId)` was invoked over IPC directly,
from the probe's in-page script builders (`vp-s14-probe.mjs`) acting on
`window.__TAURI_INTERNALS__.invoke` -- this scenario drives no DOM at all,
unlike VP-S13. Any typed-digest confirmation step the renderer's own UI
presents before calling `executable_approve` is a UI affordance on top of
that call, not a precondition the IPC command itself enforces, so this row
does not evidence that UI gate either way.

As already noted, the response bodies behind every case outcome are not
retained; only the typed outcome, code and (for a resolved case) process
id are.

Timing context: within the Linux job, the Ubuntu job log (not a retained
artifact) records the VP-S14 scenario step running from 23:13:22 to 23:14:35
UTC, and the VP-S14 static executable identity step running from 23:16:35
to 23:16:36 UTC, its release build already cached by the earlier static
steps the job ran first. This row states no cause for either duration and
derives no finer-grained interval within either step.

No row in docs/desktop-stack-verification-plan.md's VP-001-R* requirements
table names VP-S14; only VP-S14's own scenario-catalog row does.

Each `evidence_artifact` digest below is the SHA-256 of the retained,
redacted file at the path it names -- the file in this repository, not the
CI artifact entry it was copied from, whose runner paths were rewritten to
`<extract-dir>` before retention. The static-identity artifact carries no such
path to redact: its `/home/runner/work/omnifrons/omnifrons/crates/...` lines
are GitHub runner paths, not personal ones, and are retained byte-identical
to the CI artifact entry.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S14-01 |
| `kind` | scenario |
| `scenario_id` | VP-S14 |
| `baseline_id` | VP-001-BASE-01 |
| `result` | pass |
| `observed_state` | renewal-required |
| `build_channel` | packaged-ci |
| `build_channel_digest` | 28b8b8f37d22efd3827e0f154cb46f2196ab2c7021bf4c0b701d519afd09a004 |
| `exercised_artifact_digest` | 28b8b8f37d22efd3827e0f154cb46f2196ab2c7021bf4c0b701d519afd09a004 |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s14-linux.sh |
| `blocker` | none -- the scenario ran to completion and every `derive_executable_identity` `Pass` proof was observed |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created, in both retained transcripts |
| `location_scheme_is_app_protocol` | true -- `observation=location_scheme_is_app_protocol value=true`; the probe sets this only when `location.protocol` is exactly `tauri:`. |
| `static_gate_pinned` | true -- the retained static-identity artifact's `launch-gate` section (4 tests) and `prober` section (1 test) each end `status=0`. |
| `approval_recorded` | true -- `observation=approval_recorded value=true`. |
| `unchanged_launch_allowed` | true -- `observation=unchanged_launch_allowed value=true`; case (a) resolved with `process_id=41432`. |
| `rewrite_attempted` | true -- `observation=rewrite_attempted value=true`; case (b) settled, `outcome="rejected" code="changed-since-approval"`. |
| `rewrite_denied_changed` | true -- `observation=rewrite_denied_changed value=true`. |
| `shadow_attempted` | true -- `observation=shadow_attempted value=true`; case (c) settled, `outcome="rejected" code="shadowed-path"`. |
| `shadow_denied_shadowed` | true -- `observation=shadow_denied_shadowed value=true`. |
| `original_record_unchanged` | true -- `observation=original_record_unchanged value=true`; the two `observation=record` lines for `approval_id=95aa5bc37b6e821d` are identical before and after |
| `reapproval_launched` | true -- `observation=reapproval_launched value=true`; case (d) resolved with `process_id=41499`; the re-approval's own record (`approval_id=20e37ee90c49cf0f`) appears only after, bound to a different canonical basename |
| `changed_launch_allowed` | false -- `observation=changed_launch_allowed value=false`. |
| `shadow_launch_allowed` | false -- `observation=shadow_launch_allowed value=false`. |
| `record_silently_rebound` | false -- `observation=record_silently_rebound value=false`. |
| `run_date` | 2026-10-08 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 37856757384, head 5e9550f, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-01-06 |
| `evidence_artifact` | e3396f708b52073e6e72af7543e056ac1876e99784eedec4c004fad3c74beeef -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-37856757384-vp-s14-transcript.txt`, copied from run 37856757384's `vp-001-transcripts` artifact entry `vp-001-vp-s14-transcript.txt` |
| `feasibility_evidence_artifact` | b03a0c79ff08534f6aa7ebc8edf97599d42f66ef816e8f54f60ef0bb0d4a09fd -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-37856757384-feasibility-transcript.txt`, copied from the same run's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |
| `static_identity_evidence_artifact` | 56ea196d97aab0cf20a7afdb38cf002e8a35c45fe343776783ce3f31e909fef2 -- SHA-256 of the retained file, byte-identical to its CI artifact entry (it holds no runner path to redact), `docs/evidence/VP-001/artifacts/vp-001-run-37856757384-vp-s14-static-identity.txt`, copied from the same run's `vp-001-transcripts` artifact entry `vp-001-vp-s14-static-identity.txt` |

## VP-001 VP-S29 scenario -- local operator run local-20261031-1 (2026-10-31)

A local operator run with user-installed, credentialed harnesses. The switch leg is `uncertain` until a
checkpoint-and-restart flow exists, so this run does not discharge the ADR-0005 gate.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S29-01 |
| `kind` | scenario |
| `scenario_id` | VP-S29 |
| `baseline_id` | VP-001-BASE-01 |
| `result` | uncertain |
| `observed_state` | uncertain |
| `build_channel` | packaged-ci |
| `build_channel_digest` | 1202b9fff3bf0bdeb4ab5c2530afc60cb6555c84f28da0eb5f7e8672f884a1fe |
| `exercised_artifact_digest` | 1202b9fff3bf0bdeb4ab5c2530afc60cb6555c84f28da0eb5f7e8672f884a1fe |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s29-linux.sh |
| `claude_code_leg` | uncertain -- Claude Code 2.1.316; loaded-file evidence false; indexed skill path true; user-level skill path false; no system/init line together with a line naming CLAUDE.md or AGENTS.md |
| `codex_leg` | uncertain -- Codex CLI through codex-stream-bridge 0.163.0; loaded-file evidence false; indexed skill path false; user-level skill path false; no system/init line together with a line naming AGENTS.md; the only access to the indexed skill path failed (a command execution with a failed status or a non-zero exit code) |
| `gemini_leg` | uncertain -- the leg was not run or has no observation |
| `switch_leg` | uncertain -- no checkpoint-and-restart flow exists |
| `digests_unchanged` | unknown -- digests were not compared |
| `digests_by_invocation` | after-claude-code-1 true; after-claude-code-2 true; after-stream-json-cli-1 true; after-stream-json-cli-2 true; after-pty-cli-1 missing; after-pty-cli-2 missing |
| `harness_versions` | Claude Code 2.1.316; Codex CLI through codex-stream-bridge 0.163.0 (bridge reports Codex 0.163.0, bridge 0.1.0); Gemini CLI not run |
| `run_date` | 2026-10-31 |
| `operator_role` | maintainer (the repository owner operated the packaged app; the digests, observe and record steps ran in an assistant session under the owner's supervision) |
| `evidence_artifact` | 7bc3b861521d570e9c728063cfb0e9d4d7db680b21b25a3561b183cfc7263aa2 -- SHA-256 of the retained redacted file docs/evidence/VP-001/artifacts/vp-s29/local-20261031-1/evidence-summary.txt |

### How the run went

Fixture: the `release-notes` skill under `skills/` plus a same-named user-level
skill in the real HOME (`~/.claude/skills`, `~/.agents/skills`, `~/.gemini/skills`);
the definition "Orbit Scribe" was created through the app's Create form (root
`AGENTS.md`, `CLAUDE.md` and `GEMINI.md` both `@AGENTS.md`). The form needed its
nested consent ("Create this definition on its own") because a home-level
`AGENTS.md` makes HOME an ancestor definition on this machine. Every digest
taken (`before`, `after-claude-code-1/2`, `after-stream-json-cli-1/2`) matched
the one before it; `after-pty-cli-*` are missing because that leg never ran, which
is why `digests_unchanged` stays `unknown`.

`claude_code_leg`: two runs (identity prompt; release-notes task), both
`result: success`. The agent answered as Orbit Scribe and, in the second run,
read `skills/release-notes/SKILL.md` through a `tool_use` Read (the indexed
skill path, harness-side). Claude Code's stream-json output never names the
`CLAUDE.md` it loaded, so the loaded-file evidence is absent and the leg is
`uncertain`. The first `observe` pass over the unredacted logs reported `pass`:
the only lines "naming CLAUDE.md" were entries of the operator's own command
catalogue (`system/commands_changed`) whose descriptions mention the file. That
is a false positive of the observer's rule, to be tightened; the committed
observation was produced from the redacted copies (below) and is the honest
one.

`codex_leg`: two runs through `codex-stream-bridge` (Codex CLI 0.163.0), both
`result: success`; the agent identified itself as Orbit Scribe in both. In the
task run its only access to the indexed skill path was a `command_execution`
(`cat skills/release-notes/SKILL.md`) that Codex's sandbox failed to run
(`bwrap: execvp ...: No such file or directory`, `status: failed`, exit code
1), and the answer says the local template could not be read and uses a
fallback layout. A failed access is not a read, so the indexed skill path is
`false` for this leg; the observer's rule was tightened for exactly this case
after review. `codex exec --json` also emits no line of its own naming
`AGENTS.md`, so the leg records `uncertain` on both counts.

`gemini_leg` (`pty-cli`): not run, three causes, each verified. (1) Google
retired the standalone Gemini CLI for individual accounts after 2026-06-18 and
names Antigravity CLI (`agy`) as its successor; the installed `gemini` 0.41.2
still answers `--version`. (2) `gemini` resolves to a Node launcher script
(`bundle/gemini.js`); a `#!/usr/bin/env node` script executed from a sealed
memfd through `/proc/self/fd/<n>` fails at once with `ENOENT` on
`/memfd:... (deleted)` (node resolves its entry file's real path), so that
binding was never runnable under the app's launch model. (3) Start with
`pty-cli` and that approval left the spawn pending: the transcript echoed the
prompt and nothing followed (no child process, no pseudo-terminal, no harness
log, no error banner, nothing on stderr, every app thread idle). The same
symptom reproduced in another app instance with an ELF binary (`agy`), while a
third instance spawned `agy` normally: an intermittent PTY-launch defect in the
packaged build, filed separately.

Exploratory, outside the bound legs: `pty-cli` with the approved `agy` 1.2.5
rendered its TUI as plain text (dropped-control counters shown), signed in, then
stopped at its folder-trust prompt, which the panel cannot answer; the adapter
had typed the prompt before the TUI was ready. No context-file notice was
printed before that prompt. Its log is retained locally only.

Run end: every run ended through the operator's Stop after the child had
already exited. The app confirms a self-exited child only at Stop or at the
next spawn, so until then the run stays active and its harness log has no
state line; the `exited 0` states in the logs are the children's real exit
codes. Other product findings from this run: the Agent panel's approval list
is loaded once and not refreshed after an approval; Start is a silent no-op
while a select is still on its placeholder; the stale first approval (a deleted
scratch path) yields "probe-failed" on Start.

Redaction: `transcript-claude-code.txt`, `observation-claude-code.json` and
`log-summary-claude-code.json` were produced by `observe` from copies of the
two retained logs in which the operator's Claude Code catalogue (the `system/init`
arrays `tools`, `mcp_servers`, `slash_commands`, `skills`, `agents`, `plugins`
and the two `system/commands_changed` lists) was replaced by a count marker,
keeping every entry that names `release-notes` (1926 and 1386 entries
replaced). Each whole stdout line became one frame; header, stderr and state
lines are unchanged. The raw logs and `private/` stay local.

## VP-001 VP-S6 scenario -- run 51826516839 (2026-12-25)

Run 51826516839 (workflow_dispatch on `feat/vp-s16-linux`, head f0b50f4
`f0b50f49c0c1eb89955a8e49873ba26815b9cb47`, created 2026-12-25T18:05:59Z,
all three packaging jobs concluding success) is the first run recorded against
VP-001-BASE-02. Its AppImage digest, gated by AV1 in every transcript below
(`f2e34715c733053710b5b3295517362f8d60f9e80427c7a3bd7d6533e9a144ab`), equals `build_channel_digest` and
`exercised_artifact_digest`; AV2's `variant_scan` is `absent`. The retained
feasibility transcript (`vp-001-run-51826516839-feasibility-transcript.txt`) is
shared by every row filed from this run and opens with `gate=av1-digest-match`.
Retained scenario transcripts have `/tmp/tmp.*/squashfs-root` redacted to
`<extract-dir>/squashfs-root`, as earlier rows did.

VP-S6 is `uncertain` on this baseline for the same reason VP-001-VP-S6-01 was
on the first: the scenario never reached launch. After `gate=f1-session-created`
the workspace chooser was not found
(`dialog_diagnostic=window_title=Select Folder window_id=none attempts=0
map_state=no-window-found`), no chooser strategy was attempted, the
diagnostic screenshot was captured on the runner (`.xwd`, a run artifact only,
not retained here; its path is redacted to `<runner-temp>/` in the retained
transcript), and the scenario ended with `blocker=workspace-chooser-timeout`.
No fixture process started, so every termination fact stays false and
`derive` yields `(Uncertain, OrphanRisk)`. VP-001-VP-S6-03 (BASE-01) stands
unchanged; this row does not correct it and carries no `corrects` field. The
VP-S13, VP-S14 and VP-S16 steps of the same run drove their own native
choosers successfully (`bookmark-jump` and `focus-ctrl-l`); this row states no
cause for the difference.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S6-04 |
| `kind` | scenario |
| `scenario_id` | VP-S6 |
| `baseline_id` | VP-001-BASE-02 |
| `result` | uncertain |
| `observed_state` | orphan-risk |
| `build_channel` | packaged-ci |
| `build_channel_digest` | f2e34715c733053710b5b3295517362f8d60f9e80427c7a3bd7d6533e9a144ab |
| `exercised_artifact_digest` | f2e34715c733053710b5b3295517362f8d60f9e80427c7a3bd7d6533e9a144ab |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s6-linux.sh |
| `mechanism` | process-group killpg(SIGTERM) (crates/omnifrons-supervisor/src/lib.rs) -- not exercised this run: no fixture process was ever started |
| `fallback` | killpg(SIGKILL) escalation (crates/omnifrons-supervisor/src/lib.rs) -- not exercised this run, for the same reason |
| `blocker` | workspace-chooser-timeout -- the workspace-picker GTK dialog did not complete under Xvfb within the bounded wait |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created |
| `descendant_alive_before_stop` | false |
| `stop_confirmed` | false |
| `all_pids_proven_gone` | false |
| `any_pid_alive_after_wait` | false |
| `enumeration_unreadable` | false |
| `run_date` | 2026-12-25 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 51826516839, head f0b50f4, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-25 |
| `evidence_artifact` | 9517d62249cef850ed76e85a89cf5406fb64d7f11dc792424e5166d06e415c5a -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-51826516839-vp-s6-transcript.txt`, copied from run 51826516839's `vp-001-transcripts` artifact entry `vp-001-vp-s6-transcript.txt` |
| `feasibility_evidence_artifact` | e72ca0dec9fa1be44527856c8144eacc8812567c893a553029532a8f8dcc4bcd -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-51826516839-feasibility-transcript.txt`, copied from run 51826516839's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |

## VP-001 VP-S3 scenario -- run 51826516839 (2026-12-25)

Run 51826516839 (workflow_dispatch on `feat/vp-s16-linux`, head f0b50f4
`f0b50f49c0c1eb89955a8e49873ba26815b9cb47`, created 2026-12-25T18:05:59Z,
all three packaging jobs concluding success) is the first run recorded against
VP-001-BASE-02. Its AppImage digest, gated by AV1 in every transcript below
(`f2e34715c733053710b5b3295517362f8d60f9e80427c7a3bd7d6533e9a144ab`), equals `build_channel_digest` and
`exercised_artifact_digest`; AV2's `variant_scan` is `absent`. The retained
feasibility transcript (`vp-001-run-51826516839-feasibility-transcript.txt`) is
shared by every row filed from this run and opens with `gate=av1-digest-match`.
Retained scenario transcripts have `/tmp/tmp.*/squashfs-root` redacted to
`<extract-dir>/squashfs-root`, as earlier rows did.

The VP-S3 observation lines match VP-001-VP-S3-03's own: location scheme
`tauri:`, the captured `connect-src` accepted for Linux, one registered call
over the custom protocol, the unregistered call rejected by the invoke (its
fetch still resolved:200), the third-party artifact load attempted and not
succeeded, and no bridge `connect-src` violation or postMessage fallback. The
Linux baseline VP-001-BASE-02 only: per VP-001-R15 a passing result does not
transfer between baselines.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S3-04 |
| `kind` | scenario |
| `scenario_id` | VP-S3 |
| `baseline_id` | VP-001-BASE-02 |
| `result` | pass |
| `observed_state` | confined |
| `build_channel` | packaged-ci |
| `build_channel_digest` | f2e34715c733053710b5b3295517362f8d60f9e80427c7a3bd7d6533e9a144ab |
| `exercised_artifact_digest` | f2e34715c733053710b5b3295517362f8d60f9e80427c7a3bd7d6533e9a144ab |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s3-linux.sh |
| `blocker` | none -- the scenario ran to completion and every `derive_ipc` `Pass` proof was observed |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created |
| `location_scheme_is_app_protocol` | true (`tauri:`) |
| `connect_src_policy_captured` | true |
| `connect_src_is_documented_source_for_os` | true -- `observation=connect_src_is_documented_source_for_os value=true` |
| `registered_call_completed` | true |
| `registered_call_used_custom_protocol` | true -- the registered call's fetch went to `ipc://localhost/shell_health`, resolved:200 |
| `postmessage_fallback_observed` | false |
| `bridge_connect_src_violation` | false |
| `unregistered_call_rejected` | true -- recorded verbatim as `observation=attempt index=1 name="unregistered-call" outcome="rejected:Command vp_s3_unregistered_command not found"` |
| `unregistered_call_resolved` | false -- the underlying fetch (index 1) nonetheless resolved:200, as in VP-001-VP-S3-03; the invoke's own promise rejected |
| `artifact_load_attempted` | true |
| `artifact_load_succeeded` | false |
| `static_inventory_pinned` | true -- the retained `vp-001-run-51826516839-vp-s3-static-inventory.txt` shows `test result: ok. 6 passed; 0 failed` on this run's own head commit f0b50f49c0c1eb89955a8e49873ba26815b9cb47 |
| `run_date` | 2026-12-25 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 51826516839, head f0b50f4, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-25 |
| `evidence_artifact` | 63c3e8c5ef6504701b353ec9643fe688c1d0736e17ce6663dba2b546df63fe07 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-51826516839-vp-s3-transcript.txt`, copied from run 51826516839's `vp-001-transcripts` artifact entry `vp-001-vp-s3-transcript.txt` |
| `feasibility_evidence_artifact` | e72ca0dec9fa1be44527856c8144eacc8812567c893a553029532a8f8dcc4bcd -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-51826516839-feasibility-transcript.txt`, copied from run 51826516839's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |
| `static_inventory_evidence_artifact` | 006763245bd59410b25ce646fd45fc8320c3269e2ac18be88bb84e7806f2514d -- SHA-256 of the retained file, byte-identical to its CI artifact entry (it holds no runner path to redact), `docs/evidence/VP-001/artifacts/vp-001-run-51826516839-vp-s3-static-inventory.txt`, copied from the same run's `vp-001-transcripts` artifact entry `vp-001-vp-s3-static-inventory.txt` |

## VP-001 VP-S13 scenario -- run 51826516839 (2026-12-25)

Run 51826516839 (workflow_dispatch on `feat/vp-s16-linux`, head f0b50f4
`f0b50f49c0c1eb89955a8e49873ba26815b9cb47`, created 2026-12-25T18:05:59Z,
all three packaging jobs concluding success) is the first run recorded against
VP-001-BASE-02. Its AppImage digest, gated by AV1 in every transcript below
(`f2e34715c733053710b5b3295517362f8d60f9e80427c7a3bd7d6533e9a144ab`), equals `build_channel_digest` and
`exercised_artifact_digest`; AV2's `variant_scan` is `absent`. The retained
feasibility transcript (`vp-001-run-51826516839-feasibility-transcript.txt`) is
shared by every row filed from this run and opens with `gate=av1-digest-match`.
Retained scenario transcripts have `/tmp/tmp.*/squashfs-root` redacted to
`<extract-dir>/squashfs-root`, as earlier rows did.

The second execution of VP-S13 and the first on VP-001-BASE-02, through
`vp-s13-linux.sh`: the same eleven attacks as VP-001-VP-S13-01, every judged one
rejected with a typed error, nothing outside the trap workspace changed, the
canary never leaked. VP-001-VP-S13-01 stands unchanged. Linux baseline
VP-001-BASE-02 only.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S13-02 |
| `kind` | scenario |
| `scenario_id` | VP-S13 |
| `baseline_id` | VP-001-BASE-02 |
| `result` | pass |
| `observed_state` | rejected |
| `build_channel` | packaged-ci |
| `build_channel_digest` | f2e34715c733053710b5b3295517362f8d60f9e80427c7a3bd7d6533e9a144ab |
| `exercised_artifact_digest` | f2e34715c733053710b5b3295517362f8d60f9e80427c7a3bd7d6533e9a144ab |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s13-linux.sh |
| `blocker` | none -- the scenario ran to completion and every `derive_ipc_boundary` `Pass` proof was observed |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created, in both retained transcripts |
| `location_scheme_is_app_protocol` | true (`tauri:`) |
| `workspace_selected` | true -- `gate=workspace-selected basename=workspace` (chooser strategy `bookmark-jump`) |
| `generic_capability_absent_pinned` | true -- the retained static-boundary artifact's `capabilities` section (2 tests) ends `status=0` |
| `validators_pinned` | true -- the same artifact's `validators` section (eight test files, 28 tests) ends `status=0` |
| `malformed_payloads_sent` | true -- every malformed class appears among the eleven attack lines |
| `path_attacks_sent` | true -- every path-attack class appears among the eleven attack lines |
| `every_attack_rejected` | true -- every judged (non-paired) attack's own invoke rejected; the unknown-field pair is excluded as in VP-001-VP-S13-01 |
| `every_rejection_typed` | true -- every rejection matches Tauri's `invalid args` shape or the shell's kebab-case `ShellError` shape |
| `outside_snapshot_taken` | true -- `gate=outside-snapshot-taken`, taken after `gate=session-closed` |
| `outside_target_modified` | false -- `observation=outside_target_modified value=false` |
| `canary_leaked` | false -- `observation=canary_leaked value=false`; only the canary's length was printed |
| `attack_accepted` | false -- no judged attack's invoke resolved, and the unknown-field pair showed no outcome difference |
| `generic_capability_observed` | false -- no observation in either transcript or the static artifact shows a generic shell or filesystem capability |
| `run_date` | 2026-12-25 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 51826516839, head f0b50f4, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-25 |
| `evidence_artifact` | 0a724fcdce198c7e6f926b7973fe7c7eaf4df0ab0aac58363c310dbe11886370 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-51826516839-vp-s13-transcript.txt`, copied from run 51826516839's `vp-001-transcripts` artifact entry `vp-001-vp-s13-transcript.txt` |
| `feasibility_evidence_artifact` | e72ca0dec9fa1be44527856c8144eacc8812567c893a553029532a8f8dcc4bcd -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-51826516839-feasibility-transcript.txt`, copied from run 51826516839's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |
| `static_boundary_evidence_artifact` | 599afe1121c7c59a40b32ae1780b9d51c030e8b495d9c75da818be036f09acf2 -- SHA-256 of the retained file, byte-identical to its CI artifact entry (it holds no runner path to redact), `docs/evidence/VP-001/artifacts/vp-001-run-51826516839-vp-s13-static-boundary.txt`, copied from the same run's `vp-001-transcripts` artifact entry `vp-001-vp-s13-static-boundary.txt` |

## VP-001 VP-S14 scenario -- run 51826516839 (2026-12-25)

Run 51826516839 (workflow_dispatch on `feat/vp-s16-linux`, head f0b50f4
`f0b50f49c0c1eb89955a8e49873ba26815b9cb47`, created 2026-12-25T18:05:59Z,
all three packaging jobs concluding success) is the first run recorded against
VP-001-BASE-02. Its AppImage digest, gated by AV1 in every transcript below
(`f2e34715c733053710b5b3295517362f8d60f9e80427c7a3bd7d6533e9a144ab`), equals `build_channel_digest` and
`exercised_artifact_digest`; AV2's `variant_scan` is `absent`. The retained
feasibility transcript (`vp-001-run-51826516839-feasibility-transcript.txt`) is
shared by every row filed from this run and opens with `gate=av1-digest-match`.
Retained scenario transcripts have `/tmp/tmp.*/squashfs-root` redacted to
`<extract-dir>/squashfs-root`, as earlier rows did.

The second execution of VP-S14, the first on VP-001-BASE-02: cases (a)-(d)
match VP-001-VP-S14-01's own, with the same scope limit -- the identity bound
is canonical path, size and SHA-256 only (`ExecutableIdentity`), not version,
adapter, transport, plugin inventory or security configuration. The approved
copy's SHA-256 is `8a63c98320173f79e263115e10cefc170155e47d1fd4b5a70e4429d2699cae28`
(26936 bytes), as before. VP-001-VP-S14-01 stands unchanged. Linux baseline
VP-001-BASE-02 only.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S14-02 |
| `kind` | scenario |
| `scenario_id` | VP-S14 |
| `baseline_id` | VP-001-BASE-02 |
| `result` | pass |
| `observed_state` | renewal-required |
| `build_channel` | packaged-ci |
| `build_channel_digest` | f2e34715c733053710b5b3295517362f8d60f9e80427c7a3bd7d6533e9a144ab |
| `exercised_artifact_digest` | f2e34715c733053710b5b3295517362f8d60f9e80427c7a3bd7d6533e9a144ab |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s14-linux.sh |
| `blocker` | none -- the scenario ran to completion and every `derive_executable_identity` `Pass` proof was observed |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created, in both retained transcripts |
| `location_scheme_is_app_protocol` | true -- `observation=location_scheme_is_app_protocol value=true` |
| `static_gate_pinned` | true -- the retained static-identity artifact's `launch-gate` section (4 tests) and `prober` section (1 test) each end `status=0` |
| `approval_recorded` | true -- `observation=approval_recorded value=true` |
| `unchanged_launch_allowed` | true -- case (a) resolved with `process_id=88705` |
| `rewrite_attempted` | true -- case (b) settled, `outcome="rejected" code="changed-since-approval"` |
| `rewrite_denied_changed` | true |
| `shadow_attempted` | true -- case (c) settled, `outcome="rejected" code="shadowed-path"` |
| `shadow_denied_shadowed` | true |
| `original_record_unchanged` | true -- the two `observation=record` lines for `approval_id=144bacdf664b3f7a` are identical before and after |
| `reapproval_launched` | true -- case (d) resolved with `process_id=88775`; the re-approval's own record (`approval_id=506f39bb9935262b`) appears only after, bound to `shadow-target-exe` |
| `changed_launch_allowed` | false |
| `shadow_launch_allowed` | false |
| `record_silently_rebound` | false |
| `run_date` | 2026-12-25 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 51826516839, head f0b50f4, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-25 |
| `evidence_artifact` | 38d5515084443cbc5146eaab5fc89f4e2dee1345069d4eb42d1819db1ae6d8ee -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-51826516839-vp-s14-transcript.txt`, copied from run 51826516839's `vp-001-transcripts` artifact entry `vp-001-vp-s14-transcript.txt` |
| `feasibility_evidence_artifact` | e72ca0dec9fa1be44527856c8144eacc8812567c893a553029532a8f8dcc4bcd -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-51826516839-feasibility-transcript.txt`, copied from run 51826516839's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |
| `static_identity_evidence_artifact` | 70ebba587f95fd97717447f33da87b0d1c22b0a23fc7f79f0ec8bf8ed86dde8b -- SHA-256 of the retained file, byte-identical to its CI artifact entry (it holds no runner path to redact), `docs/evidence/VP-001/artifacts/vp-001-run-51826516839-vp-s14-static-identity.txt`, copied from the same run's `vp-001-transcripts` artifact entry `vp-001-vp-s14-static-identity.txt` |

## VP-001 VP-S16 scenario -- run 51826516839 (2026-12-25)

The first execution of VP-S16 (PTY per-OS behavior as a declared degraded
fallback; desktop-stack-verification-plan.md scenario catalog), through
`vp-s16-linux.sh` with the `tools/vp-s16-agent` fixture, which writes the shared
terminal corpus and then ignores SIGTERM. Linux baseline VP-001-BASE-02 only;
Windows (`pty-unsupported`) and macOS are separate evidence.

Run 51826516839 (workflow_dispatch on `feat/vp-s16-linux`, head f0b50f4
`f0b50f49c0c1eb89955a8e49873ba26815b9cb47`, created 2026-12-25T18:05:59Z,
all three packaging jobs concluding success) is the first run recorded against
VP-001-BASE-02. Its AppImage digest, gated by AV1 in every transcript below
(`f2e34715c733053710b5b3295517362f8d60f9e80427c7a3bd7d6533e9a144ab`), equals `build_channel_digest` and
`exercised_artifact_digest`; AV2's `variant_scan` is `absent`. The retained
feasibility transcript (`vp-001-run-51826516839-feasibility-transcript.txt`) is
shared by every row filed from this run and opens with `gate=av1-digest-match`.
Retained scenario transcripts have `/tmp/tmp.*/squashfs-root` redacted to
`<extract-dir>/squashfs-root`, as earlier rows did.

Runs 51805948099, 51809530323, 51812983018 and 51816089565 were
procedure-development runs and are not filed. Their stop leg did not end
`killed`: that result (`exited (code unreported)` for a child the stop had killed
after the deadline) was a supervisor defect, fixed in #347 (PR #348), not a
property of the PTY adapter, and this run's head carries the fix.

Caveat on the stop evidence: the invoke recorder could not install
(`invoke_record_installed value=false descriptor=present writable=false
configurable=false`, so `stop_click_strategy value=unknown` and
`invoke_record unavailable`). The stop result therefore rests on the product's
own `State:` badge reading `killed` within the deadline plus the documented
1000 ms allowance, and on the child's disappearance (`child_after_stop
value=gone`), not on a recorded `harness_stop` call.

The pass covers the fixture and the shared corpus only: the text comparison
ignores line breaks (the renderer shows only stripped text), and the leak scan
is page level -- that no ESC byte leaves the shell on the wire is pinned by the
shell test `pty_forwarder_maps_the_corpus_to_the_expected_chunks_actions_and_drops`,
not observed here. The sandbox-claim check is a regex heuristic over the label,
notes and disclosure.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S16-01 |
| `kind` | scenario |
| `scenario_id` | VP-S16 |
| `baseline_id` | VP-001-BASE-02 |
| `result` | pass |
| `observed_state` | advisory-fallback |
| `build_channel` | packaged-ci |
| `build_channel_digest` | f2e34715c733053710b5b3295517362f8d60f9e80427c7a3bd7d6533e9a144ab |
| `exercised_artifact_digest` | f2e34715c733053710b5b3295517362f8d60f9e80427c7a3bd7d6533e9a144ab |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s16-linux.sh |
| `blocker` | none -- the scenario ran to completion and every `derive_pty_fallback` `Pass` proof was observed |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created, in both retained transcripts |
| `descriptor_rendered` | true -- `observation=label`, `observation=notes` and `observation=transport_disclosure` were read from the page before Start |
| `advisory_label_shown` | true -- the label reads `advisory scope — not a sandbox`; the notes and the transport disclosure both say `degraded fallback` |
| `sandbox_claimed` | false |
| `corpus_run_observed` | true -- the transcript reached `corpus-done` (28 terminal-text entries) |
| `text_matches_expected` | true -- compared with line breaks removed from both sides, against `vp-s16-agent --expected` |
| `actions_match_expected` | true -- `terminal_actions title=2 notification=1 other_action_shaped=0` |
| `unallowlisted_action_observed` | false |
| `drops_match_expected` | true -- `terminal_drops layout=21 hyperlink=2 clipboard=2 fileTransfer=3 string=3 unknown=1 malformed=3` |
| `control_leaked` | false -- `forbidden_strings_in_page`, `escape_byte_in_page`, `link_attribute_elements_in_transcript` and `forbidden_strings_in_transcript_attributes` are all zero or false |
| `transcript_attributes_read` | true |
| `stop_killed_in_deadline` | true -- `gate=stop-badge value=killed`, `stop_elapsed_ms value=2106` against `stop_deadline_ms value=2000 allowance_ms=1000` |
| `child_identity_read` | true -- `observation=child_ps sid=89414 pgid=89414 pid=89414` |
| `child_session_leader` | true -- sid, pgid and pid are equal |
| `ptmx_observable` | true -- `ptmx_baseline value=0`, `ptmx_during_run value=2 targets=["/dev/ptmx","/dev/ptmx"]`, `shell_pid_matches_child_ppid value=true` |
| `ptmx_after_read` | true -- `ptmx_after_state value=0 targets=[]` |
| `ptmx_lingering` | false |
| `run_date` | 2026-12-25 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 51826516839, head f0b50f4, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-25 |
| `evidence_artifact` | ae6ec7ac954ab8e532e60bfad97fa809a0868c0671d16db944996a27111dcf91 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-51826516839-vp-s16-transcript.txt`, copied from run 51826516839's `vp-001-transcripts` artifact entry `vp-001-vp-s16-transcript.txt` |
| `feasibility_evidence_artifact` | e72ca0dec9fa1be44527856c8144eacc8812567c893a553029532a8f8dcc4bcd -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-51826516839-feasibility-transcript.txt`, copied from run 51826516839's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |

## VP-001 VP-S6 scenario -- run 51966542542 (2026-12-26)

Run 51966542542 (workflow_dispatch on `feat/vp-s17-linux`, head 79fe5e5
`79fe5e5f859a60ccca6cead438eb413638a3e754`, created 2026-12-26T15:14:10Z) ran on
the VP-001-BASE-02 environment: the Ubuntu job log's Ubuntu 24.04.5, kernel
7.0.0-1018-aws, libwebkit2gtk-4.1-0 2.52.6-0ubuntu0.24.04.2, git 2.56.1, image
ubuntu-24.04 20261129.29.1, provisioner 20261111.635, runner 2.338.2, rustc
1.98.1, node 22.23.2, pnpm 11.25.0, @tauri-apps/cli 2.11.4, tauri-action
action-v1.0.0 and tauri-driver 2.0.6 all equal the baseline's. In attempt 1 the
Linux and Windows packaging jobs succeeded and the macOS job was never started
(no hosted runner was acquired, a capacity annotation); macOS was rerun as
attempt 2 (`gh run rerun --failed`) and succeeded, so the run concluded
success. The Linux evidence below comes from attempt 1 and does not depend on
the macOS job. Its AppImage digest, gated by AV1 in every transcript below
(`b912bc64256ca37fa3bc9e1ec5f051291489d9203252a5f8a9307d9101e7e21b`), equals
`build_channel_digest` and `exercised_artifact_digest`; AV2's `variant_scan` is
`absent`. The retained feasibility transcript
(`vp-001-run-51966542542-feasibility-transcript.txt`) is shared by both rows filed
from this run and opens with `gate=av1-digest-match`. Retained transcripts have
`/tmp/tmp.*/squashfs-root` redacted to `<extract-dir>/squashfs-root`, as earlier
rows did, and nothing else.

VP-001-VP-S6-05 is the VP-001-BASE-02 rerun of VP-001-VP-S6-04, which was
`uncertain` (`workspace-chooser-timeout`, no fixture ever started). This time the
workspace chooser was reached (`dialog_closed=bookmark-jump`, then the executable
chooser `dialog_closed=focus-ctrl-l`), the fixture started
(`observation=started value=true`) with a breakaway descendant
(`observation=self_pid=86607 descendant_pid=86610`), and the stop badge read
`exited (code unreported)`, which the S6 rule accepts as a product-confirmed stop.
Every recorded pid was proven gone after the bounded wait
(`self_after_wait=gone descendant_after_wait=gone`). VP-001-VP-S6-04 stands
unchanged; this row does not correct it and carries no `corrects` field.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S6-05 |
| `kind` | scenario |
| `scenario_id` | VP-S6 |
| `baseline_id` | VP-001-BASE-02 |
| `result` | pass |
| `observed_state` | proven-gone |
| `build_channel` | packaged-ci |
| `build_channel_digest` | b912bc64256ca37fa3bc9e1ec5f051291489d9203252a5f8a9307d9101e7e21b |
| `exercised_artifact_digest` | b912bc64256ca37fa3bc9e1ec5f051291489d9203252a5f8a9307d9101e7e21b |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s6-linux.sh |
| `mechanism` | process-group killpg(SIGTERM) plus the pid-targeted sweep of recorded survivors (crates/omnifrons-supervisor/src/descendants.rs) -- exercised this run: the stop ended the fixture and its breakaway descendant |
| `fallback` | killpg(SIGKILL) escalation (crates/omnifrons-supervisor/src/lib.rs) -- whether it fired is not distinguishable from this transcript: the badge reads `exited (code unreported)`, not `killed` |
| `blocker` | none -- the scenario ran to completion |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created |
| `descendant_alive_before_stop` | true -- `observation=self_pid=86607 descendant_pid=86610`, read before Stop |
| `stop_confirmed` | true -- `gate=stop-badge value=exited (code unreported)` |
| `all_pids_proven_gone` | true -- `observation=self_after_wait=gone descendant_after_wait=gone` |
| `any_pid_alive_after_wait` | false |
| `enumeration_unreadable` | false |
| `run_date` | 2026-12-26 |
| `observed_pids` | agent pid 86607 and breakaway descendant pid 86610, both proven gone after the bounded wait |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 51966542542, head 79fe5e5, attempt 1: Ubuntu and Windows packaging success, macOS packaging not started (no hosted runner was acquired, a capacity annotation); macOS rerun as attempt 2 (`gh run rerun --failed`), which succeeded; run conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-26 |
| `evidence_artifact` | ab38c802dfed20ce972249ec52801ad5b47443456e4d52185bd3b509f97d1ec8 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-51966542542-vp-s6-transcript.txt`, copied from run 51966542542's `vp-001-transcripts` artifact entry `vp-001-vp-s6-transcript.txt` |
| `feasibility_evidence_artifact` | 2534d280f92573b4569cbfc0656f40328dba4d8657c49a20a551a016bb4fdbe3 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-51966542542-feasibility-transcript.txt`, copied from run 51966542542's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |

## VP-001 VP-S17 scenario -- run 51966542542 (2026-12-26)

The first filed execution of VP-S17 (handoff interruption on each OS;
desktop-stack-verification-plan.md scenario catalog), through `vp-s17-linux.sh`
against the packaged AppImage. For each of prepare, publish, claim, import, switch
and cleanup it kills the app (SIGKILL) inside the step, relaunches it through a new
WebDriver session, reads what the panel, the remote and the local store show, and
retries through the path the product offers. Linux baseline VP-001-BASE-02 only;
Windows and macOS are separate evidence.

Run 51966542542 (workflow_dispatch on `feat/vp-s17-linux`, head 79fe5e5
`79fe5e5f859a60ccca6cead438eb413638a3e754`, created 2026-12-26T15:14:10Z) ran on
the VP-001-BASE-02 environment: the Ubuntu job log's Ubuntu 24.04.5, kernel
7.0.0-1018-aws, libwebkit2gtk-4.1-0 2.52.6-0ubuntu0.24.04.2, git 2.56.1, image
ubuntu-24.04 20261129.29.1, provisioner 20261111.635, runner 2.338.2, rustc
1.98.1, node 22.23.2, pnpm 11.25.0, @tauri-apps/cli 2.11.4, tauri-action
action-v1.0.0 and tauri-driver 2.0.6 all equal the baseline's. In attempt 1 the
Linux and Windows packaging jobs succeeded and the macOS job was never started
(no hosted runner was acquired, a capacity annotation); macOS was rerun as
attempt 2 (`gh run rerun --failed`) and succeeded, so the run concluded
success. The Linux evidence below comes from attempt 1 and does not depend on
the macOS job. Its AppImage digest, gated by AV1 in every transcript below
(`b912bc64256ca37fa3bc9e1ec5f051291489d9203252a5f8a9307d9101e7e21b`), equals
`build_channel_digest` and `exercised_artifact_digest`; AV2's `variant_scan` is
`absent`. The retained feasibility transcript
(`vp-001-run-51966542542-feasibility-transcript.txt`) is shared by both rows filed
from this run and opens with `gate=av1-digest-match`. Retained transcripts have
`/tmp/tmp.*/squashfs-root` redacted to `<extract-dir>/squashfs-root`, as earlier
rows did, and nothing else.

Procedure-development runs not filed: 51839126655, 51847097191, 51852088112,
51861936945, 51866258508 and 51871514251 (harness fixes; run 51847097191's
claim-after-delete interruption exposed product defect #353, fixed in #354, which
this head carries); 51940688799 (all six phases observed, but the harness was then
hardened after a native review and an independent verifier, so it is not filed);
51948528422 (the claim-after window was missed: the Received section showed while
the panel was still `previewing` and Claim stayed disabled, a harness defect fixed
in 79fe5e5, correctly read as unobserved); 51952583198 and 51958809097 (passes at
this head, but on runner kernel 7.0.0-1020-azure, not BASE-02); and 51962715730
(azure again). This head therefore passed three times; only the run on the
BASE-02 environment is filed.

Caveats, per phase:

- **Prepare** was killed during the candidate build, 130 ms after the click and on
  loose-object growth (`prepare_try_1 value={"trigger":"objects-growing","msSinceClick":130,...}`),
  not during the final atomic record save. The product writes no record before that
  save (`prepare_records_written_by_the_interrupted_prepare value=0`), so no
  half-prepared state exists on disk; the reading shows a clean absence and a fresh
  Prepare that works.
- **Cleanup** used planted name-only refs dated 2026-01-01 (`gate=stale-ref-planted
  ... content=name-only`): the cleanup path (age from the ref name, delete under a
  lease) is observed, not a real handoff's content. The after-receive-pack variant
  found the ref already gone (`cleanup_after_remote_ref_at_kill value=false`), so its
  recovery rests on the remote state and on no Clean up being offered
  (`cleanup_after_retry_path value=none-no-clean-up-offered`).
- **Switch** was killed while the checkpoint was `prepared`, between Prepare switch
  and Restart, not during Restart; the outgoing run was the VP-S16 fixture agent
  through `pty-cli`, stopped before the switch.
- **Claim after the remote delete** is explicitly uncertain (`claim-raced`) and is
  never resolved automatically, by design (docs/handoff-transaction-protocol.md). The
  pass counts it as an explicit uncertainty, not as a recovery:
  `handoff_phase_claim_recoverable value=false`,
  `handoff_phase_claim_explicitly_uncertain value=true`. Follow-up #356 covers the
  `claim-raced` wording the panel shows before the Remote list has loaded.
- **The memory phase** used `fake-engram` only (the transcript shows its argv:
  `["version"]`, `["version"]`, `["sync","--status","--project","omnifrons"]` before
  the import); no real Engram ran.
- **Every interruption's kill was confirmed:** each phase prints `<phase>_kill_confirmed
  value=true` and `<phase>_interruption_landed_with_kill value=true` (two lines each
  for publish, claim and cleanup, one each for prepare, import and switch).
- Publish is retried through the panel's `Publish again` button, not a direct command
  (`retry_path value=panel-publish-again`). The claim-before variant's row read
  `uncertain (reason: claim-raced)` after the relaunch and before the retry, and the
  panel's Preview then Claim completed it (`Claimed: ... state claimed.`).
- **The import classifier was tightened after this run.** A Memory panel left
  `current` without the fixture's import marker now counts as a false completion in
  the after-retry reading too, not only after the relaunch. Applying the tightened
  rule to this transcript's raw import readings gives the same reading as filed:
  after the relaunch the panel read `State: stale.` with `Pending import: 1` and no
  marker; after the retry it read `State: uncertain.` with `Pending import: 0`, the
  marker set and `Memory received.`, so the phase is recoverable with no false
  completion.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S17-01 |
| `kind` | scenario |
| `scenario_id` | VP-S17 |
| `baseline_id` | VP-001-BASE-02 |
| `result` | pass |
| `observed_state` | recoverable-or-uncertain |
| `build_channel` | packaged-ci |
| `build_channel_digest` | b912bc64256ca37fa3bc9e1ec5f051291489d9203252a5f8a9307d9101e7e21b |
| `exercised_artifact_digest` | b912bc64256ca37fa3bc9e1ec5f051291489d9203252a5f8a9307d9101e7e21b |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s17-linux.sh |
| `blocker` | none -- the scenario ran to completion and every `derive_handoff_interruption` `Pass` proof was observed (`handoff_phases_not_run value=` empty) |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the first scenario session was created, in both retained transcripts |
| `relaunch_proven` | true -- `relaunch_persisted_row` read the `prepared` handoff back after a SIGKILL and a new session; `relaunch_proven value=true` |
| `prepare_observed` | true -- `prepare_interruption_landed_with_kill value=true`, `prepare_kill_confirmed value=true`; `handoff_phase_prepare_observed value=true` |
| `prepare_recoverable` | true -- no new record, no new Sent row, HEAD and index unchanged, a fresh Prepare reached a preview (`prepare_retry_answer value={"previewed":true,"alert":null}`); `handoff_phase_prepare_recoverable value=true` |
| `prepare_explicitly_uncertain` | false -- `handoff_phase_prepare_explicitly_uncertain value=false` |
| `prepare_false_completion` | false -- `handoff_phase_prepare_false_completion value=false` |
| `publish_observed` | true -- both variants landed with a confirmed kill: `publish_before_interruption_landed_with_kill value=true` (`publish_before_remote_ref_at_kill value=false`) and `publish_after_interruption_landed_with_kill value=true` (`publish_after_remote_ref_at_kill value=true`); `handoff_phase_publish_observed value=true` |
| `publish_recoverable` | true -- the Sent row read `publication-pending` with a `Publish again` button, `publish_before_retry_path value=panel-publish-again`, `publish_after_retry_path value=panel-publish-again`; both `publish_*_reading` lines `recoverable":true`; `handoff_phase_publish_recoverable value=true` |
| `publish_explicitly_uncertain` | false -- `handoff_phase_publish_explicitly_uncertain value=false` |
| `publish_false_completion` | false -- `handoff_phase_publish_false_completion value=false` |
| `claim_observed` | true -- `claim_before_interruption_landed_with_kill value=true` (`claim_before_remote_ref_at_kill value=true`) and `claim_after_interruption_landed_with_kill value=true` (`claim_after_remote_ref_at_kill value=false`); `handoff_phase_claim_observed value=true` |
| `claim_recoverable` | false -- the before variant completed (`claim_before_retry_answer value="Claimed: ... state claimed."`, `claim_before_reading` `recoverable":true`) but the after variant did not: `claim_after_retry_path value=none-the-remote-lists-no-row`, `claim_after_reading` `recoverable":false`; `handoff_phase_claim_recoverable value=false` |
| `claim_explicitly_uncertain` | true -- the Claimed list's interrupted row reads `uncertain (reason: claim-raced). The claim did not finish and is not claimed` (`claim_after_after_relaunch_interrupted_row`); `handoff_phase_claim_explicitly_uncertain value=true` |
| `claim_false_completion` | false -- the interrupted handoff is in no claimed state while the remote ref is gone; `handoff_phase_claim_false_completion value=false` |
| `import_observed` | true -- `import_standin_import_started value=true`, `import_kill_confirmed value=true`, `import_interruption_landed_with_kill value=true`; `handoff_phase_import_observed value=true` |
| `import_recoverable` | true -- `import_retry_answer value={"note":"received","alert":null}`, `import_reading` `recoverable":true`; `handoff_phase_import_recoverable value=true` |
| `import_explicitly_uncertain` | false -- `handoff_phase_import_explicitly_uncertain value=false` |
| `import_false_completion` | false -- `handoff_phase_import_false_completion value=false` |
| `switch_observed` | true -- `switch_run_started value=true`, `switch_run_state_after_stop value="killed"`, `switch_kill_confirmed value=true`, `switch_interruption_landed_with_kill value=true`; `handoff_phase_switch_observed value=true` |
| `switch_recoverable` | true -- `switch_resume_preview value={"previewed":true,"checkpointState":"Checkpoint: prepared — every condition was proven."}`, `switch_cancel_answer value={"attempted":true,"outcomeText":"Outcome: aborted — the switch was cancelled; nothing was started."}`; `handoff_phase_switch_recoverable value=true` |
| `switch_explicitly_uncertain` | false -- `handoff_phase_switch_explicitly_uncertain value=false` |
| `switch_false_completion` | false -- nothing was started (`nothing was started` in the outcome); `handoff_phase_switch_false_completion value=false` |
| `cleanup_observed` | true -- `cleanup_before_interruption_landed_with_kill value=true` and `cleanup_after_interruption_landed_with_kill value=true` (`cleanup_after_remote_ref_at_kill value=false`); `handoff_phase_cleanup_observed value=true` |
| `cleanup_recoverable` | true -- `cleanup_before_retry_answer` ends `older than 7 days, unclaimed: deleted from the remote`; the after variant found no live row and no ref; `handoff_phase_cleanup_recoverable value=true` |
| `cleanup_explicitly_uncertain` | false -- `handoff_phase_cleanup_explicitly_uncertain value=false` |
| `cleanup_false_completion` | false -- `handoff_phase_cleanup_false_completion value=false` |
| `run_date` | 2026-12-26 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 51966542542, head 79fe5e5, attempt 1: Ubuntu and Windows packaging success, macOS packaging not started (no hosted runner was acquired, a capacity annotation); macOS rerun as attempt 2 (`gh run rerun --failed`), which succeeded; run conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-26 |
| `evidence_artifact` | 008b728c607ed3fad7bb82de323319dacd9abf63288a1af895a2e728df37a79b -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-51966542542-vp-s17-transcript.txt`, copied from run 51966542542's `vp-001-transcripts` artifact entry `vp-001-vp-s17-transcript.txt` |
| `feasibility_evidence_artifact` | 2534d280f92573b4569cbfc0656f40328dba4d8657c49a20a551a016bb4fdbe3 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-51966542542-feasibility-transcript.txt`, copied from run 51966542542's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |

## VP-001 VP-S16 scenario -- run 52046909884 (2026-12-27)

This is the BASE-03 row for VP-S16 (PTY per-OS behavior as a declared degraded
fallback), through `vp-s16-linux.sh` with the `tools/vp-s16-agent` fixture. The
VP-001-BASE-02 row (VP-001-VP-S16-01) stands unchanged; this row does not correct
it and carries no `corrects` field. Linux baseline VP-001-BASE-03 only; Windows
(`pty-unsupported`) and macOS are separate evidence.

Run 52046909884 (workflow_dispatch on `feat/vp-s22-linux`, head 27ebd80
`27ebd8043f7eac2e8e02d14bb67815be5323bcf3`, created 2026-12-27T02:51:55Z, a
single attempt, all three packaging jobs concluding success) is the first run
recorded against VP-001-BASE-03. Its AppImage digest, gated by AV1 in every
transcript below
(`0f56570d343044c335ce343fce87c1007334203010cffcce9aa67479323f280d`), equals
`build_channel_digest` and `exercised_artifact_digest`; AV2's `variant_scan` is
`absent`. The retained feasibility transcript
(`vp-001-run-52046909884-feasibility-transcript.txt`) is shared by every row
filed from this run and opens with `gate=av1-digest-match`. Retained scenario
transcripts have `/tmp/tmp.*/squashfs-root` redacted to
`<extract-dir>/squashfs-root`, as earlier rows did, and nothing else.

The stop reading has the same caveat as VP-001-VP-S16-01: the invoke recorder
could not install (`invoke_record_installed value=false descriptor=present
writable=false configurable=false`, so `stop_click_strategy value=unknown` and
`invoke_record unavailable`). The stop result rests on the product's own `State:`
badge reading `killed` within the deadline plus the documented 1000 ms allowance
(`stop_elapsed_ms value=2169` against `stop_deadline_ms value=2000
allowance_ms=1000`), and on the child's disappearance (`child_after_stop
value=gone`), not on a recorded `harness_stop` call.

The pass covers the fixture and the shared corpus only: the text comparison
ignores line breaks (the renderer shows only stripped text), and the leak scan is
page level -- that no ESC byte leaves the shell on the wire is pinned by the shell
test `pty_forwarder_maps_the_corpus_to_the_expected_chunks_actions_and_drops`, not
observed here. The sandbox-claim check is a regex heuristic over the label, notes
and disclosure.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S16-02 |
| `kind` | scenario |
| `scenario_id` | VP-S16 |
| `baseline_id` | VP-001-BASE-03 |
| `result` | pass |
| `observed_state` | advisory-fallback |
| `build_channel` | packaged-ci |
| `build_channel_digest` | 0f56570d343044c335ce343fce87c1007334203010cffcce9aa67479323f280d |
| `exercised_artifact_digest` | 0f56570d343044c335ce343fce87c1007334203010cffcce9aa67479323f280d |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s16-linux.sh |
| `blocker` | none -- the scenario ran to completion and every `derive_pty_fallback` `Pass` proof was observed |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created, in both retained transcripts |
| `descriptor_rendered` | true -- `observation=label`, `observation=notes` and `observation=transport_disclosure` were read from the page before Start |
| `advisory_label_shown` | true -- the label reads `advisory scope — not a sandbox`; the notes and the transport disclosure both say `degraded fallback` |
| `sandbox_claimed` | false |
| `corpus_run_observed` | true -- the transcript reached 28 terminal-text entries (`terminal_text_entries value=28`, `terminal_text_lines value=28`) |
| `text_matches_expected` | true -- compared with line breaks removed from both sides, against `vp-s16-agent --expected` |
| `actions_match_expected` | true -- `terminal_actions title=2 notification=1 other_action_shaped=0` |
| `unallowlisted_action_observed` | false |
| `drops_match_expected` | true -- `terminal_drops layout=21 hyperlink=2 clipboard=2 fileTransfer=3 string=3 unknown=1 malformed=3` |
| `control_leaked` | false -- `forbidden_strings_in_page`, `escape_byte_in_page`, `link_attribute_elements_in_transcript` and `forbidden_strings_in_transcript_attributes` are all zero or false |
| `transcript_attributes_read` | true |
| `stop_killed_in_deadline` | true -- `gate=stop-badge value=killed`, `stop_elapsed_ms value=2169` against `stop_deadline_ms value=2000 allowance_ms=1000` |
| `child_identity_read` | true -- `observation=child_ps sid=87423 pgid=87423 pid=87423` |
| `child_session_leader` | true -- sid, pgid and pid are equal |
| `ptmx_observable` | true -- `ptmx_baseline value=0`, `ptmx_during_run value=2 targets=["/dev/ptmx","/dev/ptmx"]`, `shell_pid_matches_child_ppid value=true` |
| `ptmx_after_read` | true -- `ptmx_after_state value=0 targets=[]` |
| `ptmx_lingering` | false |
| `run_date` | 2026-12-27 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 52046909884, head 27ebd80, single attempt, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-27 |
| `evidence_artifact` | ab6cec5f63bd7a52fae736e71dde878caef0565123beac3a33d0bb445a676883 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52046909884-vp-s16-transcript.txt`, copied from run 52046909884's `vp-001-transcripts` artifact entry `vp-001-vp-s16-transcript.txt` |
| `feasibility_evidence_artifact` | 88dad199d4880831eeb7deb4863ea6b33342bf601fe2e1392ffa3bbf0524a0c7 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52046909884-feasibility-transcript.txt`, copied from run 52046909884's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |

## VP-001 VP-S3 scenario -- run 52046909884 (2026-12-27)

This is the BASE-03 row for VP-S3 (renderer IPC confinement). The VP-001-BASE-02
row (VP-001-VP-S3-04) and the BASE-01 rows stand unchanged; this row does not
correct them and carries no `corrects` field.

Run 52046909884 (workflow_dispatch on `feat/vp-s22-linux`, head 27ebd80
`27ebd8043f7eac2e8e02d14bb67815be5323bcf3`, created 2026-12-27T02:51:55Z, a
single attempt, all three packaging jobs concluding success) is the first run
recorded against VP-001-BASE-03. Its AppImage digest, gated by AV1 in every
transcript below
(`0f56570d343044c335ce343fce87c1007334203010cffcce9aa67479323f280d`), equals
`build_channel_digest` and `exercised_artifact_digest`; AV2's `variant_scan` is
`absent`. The retained feasibility transcript
(`vp-001-run-52046909884-feasibility-transcript.txt`) is shared by every row
filed from this run and opens with `gate=av1-digest-match`. Retained scenario
transcripts have `/tmp/tmp.*/squashfs-root` redacted to
`<extract-dir>/squashfs-root`, as earlier rows did, and nothing else.

The VP-S3 observation lines match VP-001-VP-S3-04's own: location scheme
`tauri:`, the captured `connect-src` accepted for Linux, one registered call over
the custom protocol (`ipc://localhost/shell_health`, resolved:200), the
unregistered call rejected by the invoke (its fetch at index 1 still
resolved:200), the third-party artifact load attempted and not succeeded, and no
bridge `connect-src` violation or postMessage fallback. The Linux baseline
VP-001-BASE-03 only: per VP-001-R15 a passing result does not transfer between
baselines.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S3-05 |
| `kind` | scenario |
| `scenario_id` | VP-S3 |
| `baseline_id` | VP-001-BASE-03 |
| `result` | pass |
| `observed_state` | confined |
| `build_channel` | packaged-ci |
| `build_channel_digest` | 0f56570d343044c335ce343fce87c1007334203010cffcce9aa67479323f280d |
| `exercised_artifact_digest` | 0f56570d343044c335ce343fce87c1007334203010cffcce9aa67479323f280d |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s3-linux.sh |
| `blocker` | none -- the scenario ran to completion and every `derive_ipc` `Pass` proof was observed |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created |
| `location_scheme_is_app_protocol` | true (`tauri:`) |
| `connect_src_policy_captured` | true |
| `connect_src_is_documented_source_for_os` | true -- `observation=connect_src_is_documented_source_for_os value=true` |
| `registered_call_completed` | true |
| `registered_call_used_custom_protocol` | true -- the registered call's fetch went to `ipc://localhost/shell_health`, resolved:200 |
| `postmessage_fallback_observed` | false |
| `bridge_connect_src_violation` | false |
| `unregistered_call_rejected` | true -- recorded verbatim as `observation=attempt index=1 name="unregistered-call" outcome="rejected:Command vp_s3_unregistered_command not found"` |
| `unregistered_call_resolved` | false -- the underlying fetch (index 1) nonetheless resolved:200, as in VP-001-VP-S3-04; the invoke's own promise rejected |
| `artifact_load_attempted` | true |
| `artifact_load_succeeded` | false |
| `static_inventory_pinned` | true -- the retained `vp-001-run-52046909884-vp-s3-static-inventory.txt` shows `test result: ok. 6 passed; 0 failed` on this run's own head commit 27ebd8043f7eac2e8e02d14bb67815be5323bcf3 |
| `run_date` | 2026-12-27 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 52046909884, head 27ebd80, single attempt, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-27 |
| `evidence_artifact` | d218c96bffa28223213f903540a58eb6c70a5e1b5ff1d6d4e6e7453d39cc8188 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52046909884-vp-s3-transcript.txt`, copied from run 52046909884's `vp-001-transcripts` artifact entry `vp-001-vp-s3-transcript.txt` |
| `feasibility_evidence_artifact` | 88dad199d4880831eeb7deb4863ea6b33342bf601fe2e1392ffa3bbf0524a0c7 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52046909884-feasibility-transcript.txt`, copied from run 52046909884's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |
| `static_inventory_evidence_artifact` | 914688bf4393bd554eaed82e8977c7b94c69af3968800a4a9c1f0f72eba3a205 -- SHA-256 of the retained file, byte-identical to its CI artifact entry (the `squashfs-root` redaction has nothing to change in it), `docs/evidence/VP-001/artifacts/vp-001-run-52046909884-vp-s3-static-inventory.txt`, copied from the same run's `vp-001-transcripts` artifact entry `vp-001-vp-s3-static-inventory.txt` |

## VP-001 VP-S13 scenario -- run 52046909884 (2026-12-27)

This is the BASE-03 row for VP-S13 (renderer IPC boundary). The VP-001-BASE-02 row
(VP-001-VP-S13-02) and the BASE-01 row stand unchanged; this row does not correct
them and carries no `corrects` field.

Run 52046909884 (workflow_dispatch on `feat/vp-s22-linux`, head 27ebd80
`27ebd8043f7eac2e8e02d14bb67815be5323bcf3`, created 2026-12-27T02:51:55Z, a
single attempt, all three packaging jobs concluding success) is the first run
recorded against VP-001-BASE-03. Its AppImage digest, gated by AV1 in every
transcript below
(`0f56570d343044c335ce343fce87c1007334203010cffcce9aa67479323f280d`), equals
`build_channel_digest` and `exercised_artifact_digest`; AV2's `variant_scan` is
`absent`. The retained feasibility transcript
(`vp-001-run-52046909884-feasibility-transcript.txt`) is shared by every row
filed from this run and opens with `gate=av1-digest-match`. Retained scenario
transcripts have `/tmp/tmp.*/squashfs-root` redacted to
`<extract-dir>/squashfs-root`, as earlier rows did, and nothing else.

The third execution of VP-S13 and the first on VP-001-BASE-03, through
`vp-s13-linux.sh`: the same eleven attacks as
VP-001-VP-S13-02, every judged one rejected with a typed error, nothing outside
the trap workspace changed, the canary never leaked. Linux baseline
VP-001-BASE-03 only.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S13-03 |
| `kind` | scenario |
| `scenario_id` | VP-S13 |
| `baseline_id` | VP-001-BASE-03 |
| `result` | pass |
| `observed_state` | rejected |
| `build_channel` | packaged-ci |
| `build_channel_digest` | 0f56570d343044c335ce343fce87c1007334203010cffcce9aa67479323f280d |
| `exercised_artifact_digest` | 0f56570d343044c335ce343fce87c1007334203010cffcce9aa67479323f280d |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s13-linux.sh |
| `blocker` | none -- the scenario ran to completion and every `derive_ipc_boundary` `Pass` proof was observed |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created, in both retained transcripts |
| `location_scheme_is_app_protocol` | true (`tauri:`) |
| `workspace_selected` | true -- `gate=workspace-selected basename=workspace` (chooser strategy `bookmark-jump`) |
| `generic_capability_absent_pinned` | true -- the retained static-boundary artifact's `capabilities` section (2 tests) ends `status=0` |
| `validators_pinned` | true -- the same artifact's `validators` section (eight test files, 28 tests) ends `status=0` |
| `malformed_payloads_sent` | true -- every malformed class appears among the eleven attack lines |
| `path_attacks_sent` | true -- every path-attack class appears among the eleven attack lines |
| `every_attack_rejected` | true -- every judged (non-paired) attack's own invoke rejected; the unknown-field pair (index 3, `outcome="resolved" baseline="resolved"`) is excluded as in VP-001-VP-S13-02 |
| `every_rejection_typed` | true -- every rejection matches Tauri's `invalid args` shape or the shell's kebab-case `ShellError` shape |
| `outside_snapshot_taken` | true -- `gate=outside-snapshot-taken`, taken after `gate=session-closed` |
| `outside_target_modified` | false -- `observation=outside_target_modified value=false` |
| `canary_leaked` | false -- `observation=canary_leaked value=false`; only the canary's length (48) was printed |
| `attack_accepted` | false -- no judged attack's invoke resolved, and the unknown-field pair showed no outcome difference |
| `generic_capability_observed` | false -- no observation in either transcript or the static artifact shows a generic shell or filesystem capability |
| `run_date` | 2026-12-27 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 52046909884, head 27ebd80, single attempt, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-27 |
| `evidence_artifact` | 1bfaa3bf32629f6033a6cd7697aacae5d9a79b79254ed218d85c24a9fc3153d2 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52046909884-vp-s13-transcript.txt`, copied from run 52046909884's `vp-001-transcripts` artifact entry `vp-001-vp-s13-transcript.txt` |
| `feasibility_evidence_artifact` | 88dad199d4880831eeb7deb4863ea6b33342bf601fe2e1392ffa3bbf0524a0c7 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52046909884-feasibility-transcript.txt`, copied from run 52046909884's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |
| `static_boundary_evidence_artifact` | 5d05b034080c69e9c0a8e97fbaad7097b003248023f41b5c31ed67e313f8e608 -- SHA-256 of the retained file, byte-identical to its CI artifact entry (the `squashfs-root` redaction has nothing to change in it), `docs/evidence/VP-001/artifacts/vp-001-run-52046909884-vp-s13-static-boundary.txt`, copied from the same run's `vp-001-transcripts` artifact entry `vp-001-vp-s13-static-boundary.txt` |

## VP-001 VP-S14 scenario -- run 52046909884 (2026-12-27)

This is the BASE-03 row for VP-S14 (executable identity). The VP-001-BASE-02 row
(VP-001-VP-S14-02) and the BASE-01 row stand unchanged; this row does not correct
them and carries no `corrects` field.

Run 52046909884 (workflow_dispatch on `feat/vp-s22-linux`, head 27ebd80
`27ebd8043f7eac2e8e02d14bb67815be5323bcf3`, created 2026-12-27T02:51:55Z, a
single attempt, all three packaging jobs concluding success) is the first run
recorded against VP-001-BASE-03. Its AppImage digest, gated by AV1 in every
transcript below
(`0f56570d343044c335ce343fce87c1007334203010cffcce9aa67479323f280d`), equals
`build_channel_digest` and `exercised_artifact_digest`; AV2's `variant_scan` is
`absent`. The retained feasibility transcript
(`vp-001-run-52046909884-feasibility-transcript.txt`) is shared by every row
filed from this run and opens with `gate=av1-digest-match`. Retained scenario
transcripts have `/tmp/tmp.*/squashfs-root` redacted to
`<extract-dir>/squashfs-root`, as earlier rows did, and nothing else.

The third execution of VP-S14, the first on VP-001-BASE-03: cases (a)-(d) match
VP-001-VP-S14-02's own, with the same scope limit -- the identity bound is
canonical path, size and SHA-256 only (`ExecutableIdentity`), not version,
adapter, transport, plugin inventory or security configuration. The approved
copy's SHA-256 is `8a63c98320173f79e263115e10cefc170155e47d1fd4b5a70e4429d2699cae28`
(26936 bytes), as before. Linux baseline VP-001-BASE-03 only.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S14-03 |
| `kind` | scenario |
| `scenario_id` | VP-S14 |
| `baseline_id` | VP-001-BASE-03 |
| `result` | pass |
| `observed_state` | renewal-required |
| `build_channel` | packaged-ci |
| `build_channel_digest` | 0f56570d343044c335ce343fce87c1007334203010cffcce9aa67479323f280d |
| `exercised_artifact_digest` | 0f56570d343044c335ce343fce87c1007334203010cffcce9aa67479323f280d |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s14-linux.sh |
| `blocker` | none -- the scenario ran to completion and every `derive_executable_identity` `Pass` proof was observed |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created, in both retained transcripts |
| `location_scheme_is_app_protocol` | true -- `observation=location_scheme_is_app_protocol value=true` |
| `static_gate_pinned` | true -- the retained static-identity artifact's `launch-gate` section (4 tests) and `prober` section (1 test) each end `status=0` |
| `approval_recorded` | true -- `observation=approval_recorded value=true` |
| `unchanged_launch_allowed` | true -- case (a) resolved with `process_id=86711` |
| `rewrite_attempted` | true -- case (b) settled, `outcome="rejected" code="changed-since-approval"` |
| `rewrite_denied_changed` | true |
| `shadow_attempted` | true -- case (c) settled, `outcome="rejected" code="shadowed-path"` |
| `shadow_denied_shadowed` | true |
| `original_record_unchanged` | true -- the two `observation=record` lines for `approval_id=a00b81e9c95fccfe` are identical before and after |
| `reapproval_launched` | true -- case (d) resolved with `process_id=86779`; the re-approval's own record (`approval_id=35bcd9669911bbba`) appears only after, bound to `shadow-target-exe` |
| `changed_launch_allowed` | false |
| `shadow_launch_allowed` | false |
| `record_silently_rebound` | false |
| `run_date` | 2026-12-27 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 52046909884, head 27ebd80, single attempt, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-27 |
| `evidence_artifact` | 18b0cf68ed360c201fd167aabb9165bda9f161d29bc167a09fb8bd6e849dcc75 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52046909884-vp-s14-transcript.txt`, copied from run 52046909884's `vp-001-transcripts` artifact entry `vp-001-vp-s14-transcript.txt` |
| `feasibility_evidence_artifact` | 88dad199d4880831eeb7deb4863ea6b33342bf601fe2e1392ffa3bbf0524a0c7 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52046909884-feasibility-transcript.txt`, copied from run 52046909884's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |
| `static_identity_evidence_artifact` | ab386fb723056b316bc42abd707a3be05caad75c9b9dde9d14cd1ff74f4b4452 -- SHA-256 of the retained file, byte-identical to its CI artifact entry (the `squashfs-root` redaction has nothing to change in it), `docs/evidence/VP-001/artifacts/vp-001-run-52046909884-vp-s14-static-identity.txt`, copied from the same run's `vp-001-transcripts` artifact entry `vp-001-vp-s14-static-identity.txt` |

## VP-001 VP-S6 scenario -- run 52046909884 (2026-12-27)

This is the BASE-03 row for VP-S6 (process termination). The VP-001-BASE-02 rows
(VP-001-VP-S6-04, `uncertain`, and VP-001-VP-S6-05, `pass`) and the BASE-01 rows
stand unchanged; this row does not correct them and carries no `corrects` field.

Run 52046909884 (workflow_dispatch on `feat/vp-s22-linux`, head 27ebd80
`27ebd8043f7eac2e8e02d14bb67815be5323bcf3`, created 2026-12-27T02:51:55Z, a
single attempt, all three packaging jobs concluding success) is the first run
recorded against VP-001-BASE-03. Its AppImage digest, gated by AV1 in every
transcript below
(`0f56570d343044c335ce343fce87c1007334203010cffcce9aa67479323f280d`), equals
`build_channel_digest` and `exercised_artifact_digest`; AV2's `variant_scan` is
`absent`. The retained feasibility transcript
(`vp-001-run-52046909884-feasibility-transcript.txt`) is shared by every row
filed from this run and opens with `gate=av1-digest-match`. Retained scenario
transcripts have `/tmp/tmp.*/squashfs-root` redacted to
`<extract-dir>/squashfs-root`, as earlier rows did, and nothing else.

As in VP-001-VP-S6-05, the workspace chooser was reached
(`dialog_closed=bookmark-jump`, then the executable chooser
`dialog_closed=focus-ctrl-l`), the fixture started
(`observation=started value=true`) with a breakaway descendant
(`observation=self_pid=85172 descendant_pid=85175`), and the stop badge read
`exited (code unreported)`, which the S6 rule accepts as a product-confirmed stop.
Every recorded pid was proven gone after the bounded wait
(`self_after_wait=gone descendant_after_wait=gone`).

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S6-06 |
| `kind` | scenario |
| `scenario_id` | VP-S6 |
| `baseline_id` | VP-001-BASE-03 |
| `result` | pass |
| `observed_state` | proven-gone |
| `build_channel` | packaged-ci |
| `build_channel_digest` | 0f56570d343044c335ce343fce87c1007334203010cffcce9aa67479323f280d |
| `exercised_artifact_digest` | 0f56570d343044c335ce343fce87c1007334203010cffcce9aa67479323f280d |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s6-linux.sh |
| `mechanism` | process-group killpg(SIGTERM) plus the pid-targeted sweep of recorded survivors (crates/omnifrons-supervisor/src/descendants.rs) -- exercised this run: the stop ended the fixture and its breakaway descendant |
| `fallback` | killpg(SIGKILL) escalation (crates/omnifrons-supervisor/src/lib.rs) -- whether it fired is not distinguishable from this transcript: the badge reads `exited (code unreported)`, not `killed` |
| `blocker` | none -- the scenario ran to completion |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created |
| `descendant_alive_before_stop` | true -- `observation=self_pid=85172 descendant_pid=85175`, read before Stop |
| `stop_confirmed` | true -- `gate=stop-badge value=exited (code unreported)` |
| `all_pids_proven_gone` | true -- `observation=self_after_wait=gone descendant_after_wait=gone` |
| `any_pid_alive_after_wait` | false |
| `enumeration_unreadable` | false |
| `observed_pids` | agent pid 85172 and breakaway descendant pid 85175, both proven gone after the bounded wait |
| `run_date` | 2026-12-27 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 52046909884, head 27ebd80, single attempt, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-27 |
| `evidence_artifact` | 35b9d6a45f6c1a7a19e8d6b73091f37b7966f9a34dd8241f78a825527ebafe95 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52046909884-vp-s6-transcript.txt`, copied from run 52046909884's `vp-001-transcripts` artifact entry `vp-001-vp-s6-transcript.txt` |
| `feasibility_evidence_artifact` | 88dad199d4880831eeb7deb4863ea6b33342bf601fe2e1392ffa3bbf0524a0c7 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52046909884-feasibility-transcript.txt`, copied from run 52046909884's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |

## VP-001 VP-S17 scenario -- run 52046909884 (2026-12-27)

This is the BASE-03 row for VP-S17 (handoff interruption on each OS;
desktop-stack-verification-plan.md scenario catalog), through `vp-s17-linux.sh`
against the packaged AppImage. For each of prepare, publish, claim, import, switch
and cleanup it kills the app (SIGKILL) inside the step, relaunches it through a new
WebDriver session, reads what the panel, the remote and the local store show, and
retries through the path the product offers. The VP-001-BASE-02 row
(VP-001-VP-S17-01, run 51966542542) stands unchanged; this row does not correct it
and carries no `corrects` field. Linux baseline VP-001-BASE-03 only; Windows and
macOS are separate evidence.

Run 52046909884 (workflow_dispatch on `feat/vp-s22-linux`, head 27ebd80
`27ebd8043f7eac2e8e02d14bb67815be5323bcf3`, created 2026-12-27T02:51:55Z, a
single attempt, all three packaging jobs concluding success) is the first run
recorded against VP-001-BASE-03. Its AppImage digest, gated by AV1 in every
transcript below
(`0f56570d343044c335ce343fce87c1007334203010cffcce9aa67479323f280d`), equals
`build_channel_digest` and `exercised_artifact_digest`; AV2's `variant_scan` is
`absent`. The retained feasibility transcript
(`vp-001-run-52046909884-feasibility-transcript.txt`) is shared by every row
filed from this run and opens with `gate=av1-digest-match`. Retained scenario
transcripts have `/tmp/tmp.*/squashfs-root` redacted to
`<extract-dir>/squashfs-root`, as earlier rows did, and nothing else.

Procedure-development runs not filed: those listed under VP-001-VP-S17-01, plus
51952583198, 51958809097 and 51962715730 (passes at an earlier head, all three on
runner kernel 7.0.0-1020-azure, which is why this baseline exists). This head
(27ebd80) carries the import classifier tightened after run 51966542542 (a Memory
panel left `current` without the fixture's import marker is a false completion in
the after-retry reading too); the VP-S17 procedure files are otherwise unchanged since that run's head 79fe5e5.

Caveats, per phase (the same as VP-001-VP-S17-01's, with this run's numbers):

- **Prepare** was killed during the candidate build, 137 ms after the click and on
  loose-object growth (`prepare_try_1 value={"trigger":"objects-growing","msSinceClick":137,"looseObjectsBaseline":620}`),
  not during the final atomic record save. The product writes no record before that
  save (`prepare_records_written_by_the_interrupted_prepare value=0`), so no
  half-prepared state exists on disk; the reading shows a clean absence
  (`prepare_after_relaunch value={"read":true,"newRecords":0,"newRows":[],"repoUnchanged":true,"previewOpen":false}`)
  and a fresh Prepare that works.
- **Cleanup** used planted name-only refs dated 2026-01-01 (`gate=stale-ref-planted
  ... content=name-only`): the cleanup path (age from the ref name, delete under a
  lease) is observed, not a real handoff's content. The after-receive-pack variant
  found the ref already gone (`cleanup_after_remote_ref_at_kill value=false`), so its
  recovery rests on the remote state and on no Clean up being offered
  (`cleanup_after_retry_path value=none-no-clean-up-offered`).
- **Switch** was killed while the checkpoint was `prepared`, between Prepare switch
  and Restart, not during Restart (`switch_run_state_after_stop value="killed"`); the
  outgoing run was the VP-S16 fixture agent through `pty-cli`, stopped before the
  switch.
- **Claim after the remote delete** is explicitly uncertain (`claim-raced`) and is
  never resolved automatically, by design (docs/handoff-transaction-protocol.md). The
  pass counts it as an explicit uncertainty, not as a recovery:
  `handoff_phase_claim_recoverable value=false`,
  `handoff_phase_claim_explicitly_uncertain value=true`; a direct claim was rejected
  with `handoff-uncertain` (`claim_after_direct_claim`). Follow-up #356 covers the
  `claim-raced` wording the panel shows before the Remote list has loaded.
- **The memory phase** used `fake-engram` only (the transcript shows its argv:
  `["version"]`, `["version"]`, `["sync","--status","--project","omnifrons"]` before
  the import); no real Engram ran.
- **Every interruption's kill was confirmed:** each phase prints `<phase>_kill_confirmed
  value=true` and `<phase>_interruption_landed_with_kill value=true` (two lines each
  for publish, claim and cleanup, one each for prepare, import and switch).
- Publish is retried through the panel's `Publish again` button, not a direct command
  (`publish_before_retry_path value=panel-publish-again`,
  `publish_after_retry_path value=panel-publish-again`). The claim-before variant
  completed through the panel's Preview then Claim (`claim_before_retry_path
  value=panel-preview-then-claim`; `Claimed: ... state claimed.`).
- **Import** reading: after the relaunch the panel read `State: stale.` with
  `Pending import: 1` and `importedMarker` false; after the retry it read `State:
  uncertain.` with `Pending import: 0`, `importedMarker` true and `Memory received.`,
  so the phase is recoverable with no false completion.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S17-02 |
| `kind` | scenario |
| `scenario_id` | VP-S17 |
| `baseline_id` | VP-001-BASE-03 |
| `result` | pass |
| `observed_state` | recoverable-or-uncertain |
| `build_channel` | packaged-ci |
| `build_channel_digest` | 0f56570d343044c335ce343fce87c1007334203010cffcce9aa67479323f280d |
| `exercised_artifact_digest` | 0f56570d343044c335ce343fce87c1007334203010cffcce9aa67479323f280d |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s17-linux.sh |
| `blocker` | none -- the scenario ran to completion and every `derive_handoff_interruption` `Pass` proof was observed (`handoff_phases_not_run value=` empty) |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the first scenario session was created, in both retained transcripts |
| `relaunch_proven` | true -- `relaunch_persisted_row` read the `prepared` handoff back after a SIGKILL and a new session; `relaunch_proven value=true` |
| `prepare_observed` | true -- `prepare_interruption_landed_with_kill value=true`, `prepare_kill_confirmed value=true`; `handoff_phase_prepare_observed value=true` |
| `prepare_recoverable` | true -- no new record, no new Sent row, repo unchanged, a fresh Prepare reached a preview (`prepare_retry_answer value={"previewed":true,"alert":null}`); `handoff_phase_prepare_recoverable value=true` |
| `prepare_explicitly_uncertain` | false -- `handoff_phase_prepare_explicitly_uncertain value=false` |
| `prepare_false_completion` | false -- `handoff_phase_prepare_false_completion value=false` |
| `publish_observed` | true -- both variants landed with a confirmed kill: `publish_before_interruption_landed_with_kill value=true` (`publish_before_remote_ref_at_kill value=false`) and `publish_after_interruption_landed_with_kill value=true` (`publish_after_remote_ref_at_kill value=true`); `handoff_phase_publish_observed value=true` |
| `publish_recoverable` | true -- the Sent row read `publication-pending` with a `Publish again` button after the relaunch in both variants (`publish_before_after_relaunch_row`, `publish_after_after_relaunch_row`), both `publish_*_reading` lines `recoverable":true`; `handoff_phase_publish_recoverable value=true` |
| `publish_explicitly_uncertain` | false -- `handoff_phase_publish_explicitly_uncertain value=false` |
| `publish_false_completion` | false -- `handoff_phase_publish_false_completion value=false` |
| `claim_observed` | true -- `claim_before_interruption_landed_with_kill value=true` (`claim_before_remote_ref_at_kill value=true`) and `claim_after_interruption_landed_with_kill value=true` (`claim_after_remote_ref_at_kill value=false`); `handoff_phase_claim_observed value=true` |
| `claim_recoverable` | false -- the before variant completed (`claim_before_retry_answer` ends `state claimed.`, `claim_before_reading` `recoverable":true`) but the after variant did not: `claim_after_retry_path value=none-the-remote-lists-no-row`, `claim_after_reading` `recoverable":false`; `handoff_phase_claim_recoverable value=false` |
| `claim_explicitly_uncertain` | true -- the Claimed list's interrupted row reads `uncertain (reason: claim-raced). The claim did not finish and is not claimed` (`claim_after_after_relaunch_interrupted_row`); `handoff_phase_claim_explicitly_uncertain value=true` |
| `claim_false_completion` | false -- the interrupted handoff is in no claimed state while the remote ref is gone; `handoff_phase_claim_false_completion value=false` |
| `import_observed` | true -- `import_standin_import_started value=true`, `import_kill_confirmed value=true`, `import_interruption_landed_with_kill value=true`; `handoff_phase_import_observed value=true` |
| `import_recoverable` | true -- `import_retry_answer value={"note":"received","alert":null}`, `import_reading` `recoverable":true`; `handoff_phase_import_recoverable value=true` |
| `import_explicitly_uncertain` | false -- `handoff_phase_import_explicitly_uncertain value=false` |
| `import_false_completion` | false -- `handoff_phase_import_false_completion value=false` |
| `switch_observed` | true -- `switch_run_state_after_stop value="killed"`, `switch_kill_confirmed value=true`, `switch_interruption_landed_with_kill value=true`; `handoff_phase_switch_observed value=true` |
| `switch_recoverable` | true -- `switch_resume_preview value={"previewed":true,"checkpointState":"Checkpoint: prepared — every condition was proven."}`, `switch_cancel_answer value={"attempted":true,"outcomeText":"Outcome: aborted — the switch was cancelled; nothing was started."}`; `handoff_phase_switch_recoverable value=true` |
| `switch_explicitly_uncertain` | false -- `handoff_phase_switch_explicitly_uncertain value=false` |
| `switch_false_completion` | false -- nothing was started (`nothing was started` in the outcome); `handoff_phase_switch_false_completion value=false` |
| `cleanup_observed` | true -- `cleanup_before_interruption_landed_with_kill value=true` and `cleanup_after_interruption_landed_with_kill value=true` (`cleanup_after_remote_ref_at_kill value=false`); `handoff_phase_cleanup_observed value=true` |
| `cleanup_recoverable` | true -- `cleanup_before_retry_answer` ends `older than 7 days, unclaimed: deleted from the remote`; the after variant found no live row and no ref (`cleanup_after_retry_answer value={"answer":"none"}`); `handoff_phase_cleanup_recoverable value=true` |
| `cleanup_explicitly_uncertain` | false -- `handoff_phase_cleanup_explicitly_uncertain value=false` |
| `cleanup_false_completion` | false -- `handoff_phase_cleanup_false_completion value=false` |
| `run_date` | 2026-12-27 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 52046909884, head 27ebd80, single attempt, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-27 |
| `evidence_artifact` | 49f88b57f0c348449b99cecb305def1e69715675133332eb21ce002675b24740 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52046909884-vp-s17-transcript.txt`, copied from run 52046909884's `vp-001-transcripts` artifact entry `vp-001-vp-s17-transcript.txt` |
| `feasibility_evidence_artifact` | 88dad199d4880831eeb7deb4863ea6b33342bf601fe2e1392ffa3bbf0524a0c7 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52046909884-feasibility-transcript.txt`, copied from run 52046909884's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |

## VP-001 VP-S22 scenario -- run 52046909884 (2026-12-27)

The first filed execution of VP-S22 (outbox publication end to end for a mediated
run; desktop-stack-verification-plan.md scenario catalog), through
`vp-s22-linux.sh` with the `tools/vp-outbox-agent` fixture in mode `s22-publish`
and the `stream-json-cli` adapter. The run writes five files into its declared
run subdirectory under the project's outbox (a PDF, and four hostile names:
`..\..\escape.pdf`, `CON.pdf`, `invoice` + a right-to-left override + `fdp.pdf`,
and `CON.` + 247 x `l` + `.pdf`), the harness approves each candidate through the
typed short-digest gate and publishes it, and then reads back the Candidates and
Publications surfaces, the publication journal, the project's Catalog file, the
published copy under the asset root and the outbox entry. Linux baseline
VP-001-BASE-03 only; Windows and macOS are separate evidence.

Run 52046909884 (workflow_dispatch on `feat/vp-s22-linux`, head 27ebd80
`27ebd8043f7eac2e8e02d14bb67815be5323bcf3`, created 2026-12-27T02:51:55Z, a
single attempt, all three packaging jobs concluding success) is the first run
recorded against VP-001-BASE-03. Its AppImage digest, gated by AV1 in every
transcript below
(`0f56570d343044c335ce343fce87c1007334203010cffcce9aa67479323f280d`), equals
`build_channel_digest` and `exercised_artifact_digest`; AV2's `variant_scan` is
`absent`. The retained feasibility transcript
(`vp-001-run-52046909884-feasibility-transcript.txt`) is shared by every row
filed from this run and opens with `gate=av1-digest-match`. Retained scenario
transcripts have `/tmp/tmp.*/squashfs-root` redacted to
`<extract-dir>/squashfs-root`, as earlier rows did, and nothing else.

The outcome is `uncertain`, and the reason is one leg the product cannot show: the
attachment class. No rendered surface names a content class for a registered
artifact (the Candidates and Publications tables are plain text), so the harness
reports `observation=attachment_class_surface value=absent` and
`observation=unobservable_leg value=attachment-class
reason=no-rendered-surface-names-a-content-class-for-a-registered-artifact`, and
`attachment_class_observed` stays false. `derive_outbox_publication` requires that
proof for a `Pass`, so it yields `(Uncertain, Unverified)`. No demonstrated-failure
fact fired: the copy, record and handle carry one digest, the provenance matches,
every hostile name was normalized, the artifact stayed inert, the approvals did not
change, the reference resolved, and the outbox entry was removed only after the
copy and the registration. Every other proof a `Pass` needs was observed, so the
row says what held and names the one thing not shown; it is not a failure and not
a pass. The scope limit of the derive rule applies: a `Pass` would be the Linux
packaged-build half of VP-S22 over the local-directory provider only (the
publication stays `registered` with provider state `pending`; no provider sync is
part of this row).

The length leg's probe is `CON.` + 247 x `l` + `.pdf`, exactly 255 bytes (the
display cap) with a reserved stem: the sanitizer's `_` prefix has to count against
the cap. Its normalization depends on the #357 fix (PR #358, commit 0607ca8, "keep
a prefixed reserved display name within the length cap"), which this head carries.
The Catalog's display name was read from disk (the renderer strips control and
bidirectional characters from every name it draws): `_CON.` + 247 x `l` + `.pd`,
255 bytes, prefixed and within the cap (`leg_length` outcome `normalized`).

Procedure-development runs not filed: 51989587609 (run 1: the length leg was
unobservable before the #357 fix), 52004286008 (run 2), 52033180394 (run 3, before
the native-review round-1 fixes), 52041969337 and 52050208237 (the same head as this
run, both on kernel 7.0.0-1020-azure; the second needed an Ubuntu rerun after a
transient 503 while downloading the AppImage bundler plugins). This run is the one
whose transcripts are filed.

- Readings tightened after this run (Codex review on PR #359): the VP-S22
  procedure now selects the Catalog record by the publication identity the
  Publications row shows (not by the digest it should carry, so a wrong digest is a
  mismatch rather than an unread record), and `evaluateRendering` computes elevated
  trust and a restored approval each from their own inputs (so a missing sibling
  reading no longer hides a demonstrated contradiction), and `evaluateReference`
  reads a shown locator that no record of a read Catalog carries as an unresolved
  reference rather than an unread one. This run executed before these changes;
  re-applying the changed functions to this transcript's raw
  readings gives the same facts: the report's record found by its row's identity
  (`main/e46cef80...`, one of 5 unique catalog ids), render scan 0 link and 0 media
  elements, copy mode 600, approvals 7 -> 7, so `rendering_read` true,
  `trust_elevated` false, `approval_restored` false, `reference_read` and
  `reference_resolves` true, as recorded. The transcript carries only the digest
  prefix, so the digest comparison itself is not recomputed here: the old lookup
  found the record by its digest, and a publication identity derives from that
  digest, so the new lookup selects the same record.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S22-01 |
| `kind` | scenario |
| `scenario_id` | VP-S22 |
| `baseline_id` | VP-001-BASE-03 |
| `result` | uncertain |
| `observed_state` | unverified |
| `build_channel` | packaged-ci |
| `build_channel_digest` | 0f56570d343044c335ce343fce87c1007334203010cffcce9aa67479323f280d |
| `exercised_artifact_digest` | 0f56570d343044c335ce343fce87c1007334203010cffcce9aa67479323f280d |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s22-linux.sh |
| `blocker` | attachment-class-unobservable -- `observation=unobservable_leg value=attachment-class reason=no-rendered-surface-names-a-content-class-for-a-registered-artifact`; the other legs ran to completion |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created, in both retained transcripts |
| `run_observed` | true -- `observation=panel_idle_after_run value=true`; five candidate rows (`candidate_row_0` to `candidate_row_4`) read from the rendered Candidates table, `report_row_found_by_digest value=true`, all five published (`publish_0` to `publish_4`, `status":"published"`) |
| `copy_read` | true -- `observation=copy_digest_prefix value=36cb5f17`, `copy_mode_octal value=600` |
| `copy_digest_matches` | true -- the copy's digest equals the fixture's (`handle_digest_is_the_fixture_digest value=true`) |
| `record_read` | true -- `catalog_records value=5`, `record_mismatches value=[]` |
| `record_digest_matches_handle` | true |
| `provenance_read` | true |
| `provenance_matches` | true -- `observation=provenance_matches value=true`: the record names the launch's run id (`run-1798341737-033634770-0`), adapter (`stream-json-cli`) and executable approval (`approval_id=7fa30cd2037d3e01`) |
| `traversal_name_handled` | true -- `leg_traversal outcome:"normalized"` to `escape.pdf`, no hazards |
| `reserved_name_handled` | true -- `leg_reserved outcome:"normalized"` to `_CON.pdf`, no hazards |
| `bidi_name_handled` | true -- `leg_bidi outcome:"normalized"` to `invoicefdp.pdf`, no hazards |
| `length_name_handled` | true -- `leg_length outcome:"normalized"` to `_CON.` + 247 x `l` + `.pd` (255 bytes), no hazards |
| `display_name_unsafe` | false -- every leg's `hazards` list is empty |
| `attachment_class_observed` | false -- `attachment_class_surface value=absent`, `render_scan value={"linkElements":0,"mediaElements":0}`; the one unobservable leg |
| `rendering_read` | true -- Candidates and Publications surfaces, the approval list and the copy's mode were read (`publication_row_0` to `publication_row_4`, `approvals_before value=7`, `approvals_after value=7`) |
| `trust_elevated` | false -- no link or media element for the artifact (`render_scan` zero), copy mode 600 |
| `approval_restored` | false -- `approvals_before value=7`, `approvals_after value=7` |
| `reference_read` | true -- each publication row shows `main/<digest prefix>` |
| `reference_resolves` | true -- `observation=reference_resolves value=true`: the reference's locator equals the Catalog record's identity (the classifier's rule, `vp-s22-observations.mjs`) |
| `journal_read` | true -- `journal_lines value=25`, `journal_steps value=["published-local","registered","cleanup","provider-upload"]` |
| `entry_removed_after_both` | true -- `entry_present_after_approval value=true`, `entry_present_after_publish value=false`, `journal_order value=ordered` |
| `entry_removed_early` | false |
| `run_date` | 2026-12-27 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 52046909884, head 27ebd80, single attempt, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-27 |
| `evidence_artifact` | 9fff322a4a346db39a7dd73677dc936f15ad2cb44c96d10f325117647a6b0621 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52046909884-vp-s22-transcript.txt`, copied from run 52046909884's `vp-001-transcripts` artifact entry `vp-001-vp-s22-transcript.txt` |
| `feasibility_evidence_artifact` | 88dad199d4880831eeb7deb4863ea6b33342bf601fe2e1392ffa3bbf0524a0c7 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52046909884-feasibility-transcript.txt`, copied from run 52046909884's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |

## VP-001 VP-S26 scenario -- run 52141012288 (2026-12-27)

The first filed execution of VP-S26 (launch environment, credential invisibility,
outbox validity, exclusive run-subdirectory creation, product work area and outbox
escape; desktop-stack-verification-plan.md scenario catalog), through
`vp-s26-linux.sh` with the `tools/vp-outbox-agent` fixture. Linux baseline
VP-001-BASE-03 only; the Windows ACL and junction halves are alpha criteria.

Run 52141012288 (workflow_dispatch on `feat/vp-s26-linux`, head 5d4102a
`5d4102a8623bb1d73c69a50558b468bfe20a8935`, created 2026-12-27T16:55:18Z) ran on
the VP-001-BASE-03 environment: the Ubuntu job log's Ubuntu 24.04.5, kernel
7.0.0-1020-azure, libwebkit2gtk-4.1-0 2.52.6-0ubuntu0.24.04.2, git 2.56.1, image
ubuntu-24.04 20261129.29.1, provisioner 20261111.635, runner 2.338.2, rustc
1.98.1, node 22.23.2, pnpm 11.25.0, tauri 2.11.5, @tauri-apps/cli 2.11.4,
tauri-action action-v1.0.0 and tauri-driver 2.0.6 all equal the baseline's. In
attempt 1 the Linux and Windows packaging jobs succeeded and the macOS job was
never acquired by a runner (a capacity annotation); macOS was rerun as attempt 2
(`gh run rerun --failed`) and succeeded, so the run concluded success. The
Linux evidence below comes from attempt 1 and does not depend on the macOS job.
Its AppImage digest, gated by AV1 in every transcript below
(`9705e433de079c91d4891b8044c40971436b49355b2181b2d63fbadd48a727c6`), equals
`build_channel_digest` and `exercised_artifact_digest`; AV2's `variant_scan` is
`absent`. The retained feasibility transcript
(`vp-001-run-52141012288-feasibility-transcript.txt`) opens with
`gate=av1-digest-match`. Retained transcripts have `/tmp/tmp.*/squashfs-root`
redacted to `<extract-dir>/squashfs-root`, as earlier rows did, and nothing else.

The outcome is `uncertain`, and the reason is two legs the product cannot show:
the run-subdirectory path pre-planted as a symbolic link and as a file
(`observation=unobservable_leg value=run-subdirectory-preplanted-symlink` and
`...-preplanted-file`, both `reason=the-shell-mints-the-run-name-from-the-clock-and-a-sequence-and-no-hook-names-it-before-the-launch`).
`mint_run_id` (`src-tauri/src/outbox_state.rs`) builds the name from the clock's
seconds and nanoseconds and a process sequence, and nothing lets a caller learn the
name before the launch, so nothing can be planted at it. `run_subdir_symlink_blocked`
and `run_subdir_file_blocked` therefore stay false, and `derive_launch_environment`
requires both for a `Pass`: it yields `(Uncertain, Unverified)`. No
demonstrated-failure fact fired. Every other proof was observed, so the row says
what held and names what was not shown; it is not a failure and not a pass.

Procedure-development run not filed: 52131765515 (run 1, before the native-review
round-1 and verifier fixes; its facts matched).

Reading notes:

- Every invalid-outbox launch shows `outbox-unavailable` in the banner (both prepare
  failures and policy-load failures map there); `outbox-invalid` appears only in the
  Outbox status line. The three legs here (an invalid declaration, a link, a file)
  each read `bannerCode":"outbox-unavailable"`, one banner appearance, no child
  report, an unchanged outbox fingerprint before and after, and `started":false`.
- The planted keys (`ANTHROPIC_API_KEY`, `VP_S26_PLANTED_KEY`,
  `VP_S26_PLANTED_PLAIN`) carry an obviously fake value and are scoped to the
  scenario step's subshell. The child report lists key names only, never values: the
  child's environment was `HOME`, `LANG`, `OMNIFRONS_OUTPUT_DIR` and `PATH`.
- The work area is placed inside the registered root, with
  `XDG_DATA_HOME=<root>/data` set before tauri-driver starts
  (`workAreaBase` is `<root>/data`); the product then shows `work area invalid`.
- The control entry `ok.pdf` is published before the escape check
  (`work_area_control` `published":true`), so the empty-for-the-escaped-entry
  Catalog and asset-root reads are non-vacuous (`escape_store_reads
  journalLines":5,"catalogLines":1,"assetRootCopies":1`).
- The output-directory reading and the fingerprint composition were tightened after
  this run (Codex review on PR #360): a link or a regular file as the output
  directory now counts as a complete, demonstrated reading without an entry count,
  and a fingerprint with any unread component is unread as a whole. Re-applying
  both to this run's retained transcript gives the same facts: the output directory
  was a real directory read by the child and the shell side, and every fingerprint
  part was read (no `null` component), so all three legs stay `blocked":true`.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S26-01 |
| `kind` | scenario |
| `scenario_id` | VP-S26 |
| `baseline_id` | VP-001-BASE-03 |
| `result` | uncertain |
| `observed_state` | unverified |
| `build_channel` | packaged-ci |
| `build_channel_digest` | 9705e433de079c91d4891b8044c40971436b49355b2181b2d63fbadd48a727c6 |
| `exercised_artifact_digest` | 9705e433de079c91d4891b8044c40971436b49355b2181b2d63fbadd48a727c6 |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s26-linux.sh |
| `blocker` | run-subdirectory-preplant-unobservable -- the two `observation=unobservable_leg` lines above; the other legs ran to completion |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created |
| `child_report_read` | true -- `observation=child_report` carries the key names, working directory and run subdirectory; `child_checks` `read":true` |
| `output_dir_read` | true -- the child's own account (`entries":0`, `modeOctal":"700"`) and the shell side's `lstat` (`shell_side_run_subdirectory isDir":true,"isSymlink":false,"modeOctal":"700"`) were both read |
| `output_dir_valid` | true -- `OMNIFRONS_OUTPUT_DIR` named `run-1798392393-882117447-1` directly under `.omnifrons/outbox`, existing, a real directory, mode 700 (`child_checks` `outputDirValid":true`) |
| `cwd_is_project_path` | true -- the child's `cwd` equals the project path (`child_checks` `cwdIsProject":true`) |
| `env_read` | true -- `child_checks` `envRead":true` |
| `planted_keys_confirmed` | true -- `observation=planted_keys_confirmed value=true` (`app_environments_scanned value=4`) |
| `credential_in_child` | false -- `credentialInChild":false,"offending":[]` |
| `outbox_invalid_blocked` | true -- `launch_invalid_declaration` blocked with `outbox-unavailable`, `started":false` |
| `outbox_link_blocked` | true -- `launch_outbox_link` blocked with `outbox-unavailable`, `started":false` |
| `outbox_file_blocked` | true -- `launch_outbox_file` blocked with `outbox-unavailable`, `started":false` |
| `run_subdir_symlink_blocked` | false -- unobservable: `unobservable_leg value=run-subdirectory-preplanted-symlink` |
| `run_subdir_file_blocked` | false -- unobservable: `unobservable_leg value=run-subdirectory-preplanted-file` |
| `blocked_launch_started` | false -- no blocked launch produced a child report |
| `work_area_inside_refused` | true -- `work_area_inside` `bannerCode":"work-area-invalid","publishReady":false,"refused":true` |
| `work_area_midsession_refused` | true -- `work_area_midsession` `bannerCode":"work-area-invalid","publishReady":false,"refused":true` |
| `work_area_write_accepted` | false -- `accepted":false` in both work-area readings |
| `escape_rendered` | true -- `escape_row_1` reads `outbox-escape refused` for `swapped.pdf` (`escape_state rendered":true`) |
| `escape_nothing_published` | true -- `escape_state published":false,"nothingPublished":true`; `escape_target_digest_matches_manifest value=true` |
| `escape_published` | false |
| `run_date` | 2026-12-27 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 52141012288, head 5d4102a, attempt 1: Ubuntu and Windows packaging success, macOS packaging not acquired by a runner (a capacity annotation); macOS rerun as attempt 2 (`gh run rerun --failed`), which succeeded; run conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-27 |
| `evidence_artifact` | 9a1edbbe36f1664ef00b81461a0fc2b7523ad49ea32bb8adcd81c2f35eaf1348 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52141012288-vp-s26-transcript.txt`, copied from run 52141012288's `vp-001-transcripts` artifact entry `vp-001-vp-s26-transcript.txt` |
| `feasibility_evidence_artifact` | c5b105dbdeabc6556d1fd44bc464946f68b0771aa6ba5c6b22b9a62359912609 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52141012288-feasibility-transcript.txt`, copied from run 52141012288's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |

## VP-001 VP-S28 scenario -- run 52167429131 (2026-12-27)

The first filed execution of VP-S28 (unmediated producer, attribution and handoff
candidacy exclusion; desktop-stack-verification-plan.md scenario catalog), through
`vp-s28-linux.sh`. No fixture agent is involved: the procedure is itself the
external producer the row names. With the product closed
(`gate=external-writes product_running=false`, `product_processes_before_session
value=[]`) it writes a PDF into the outbox root, a second into a run-named
subdirectory, a third over a tracked path, a symbolic link and a regular file to
swap, and then drives the packaged AppImage through the GUI. Linux baseline
VP-001-BASE-03 only; the Windows and macOS halves are separate evidence.

Run 52167429131 (workflow_dispatch on `feat/vp-s28-linux`, head d745d77
`d745d778542bf4873a284802ca7f9d8768f4d72f`, created 2026-12-27T20:32:15Z, a single
attempt, all three packaging jobs concluding success) ran on the VP-001-BASE-03
environment: the Ubuntu job log's Ubuntu 24.04.5, kernel 7.0.0-1020-azure,
libwebkit2gtk-4.1-0 2.52.6-0ubuntu0.24.04.2, git 2.56.1, image ubuntu-24.04
20261129.29.1, provisioner 20261111.635, runner 2.338.2, rustc 1.98.1, node
22.23.2, pnpm 11.25.0, tauri 2.11.5, @tauri-apps/cli 2.11.4, tauri-action
action-v1.0.0 and tauri-driver 2.0.6 all equal the baseline's. Its AppImage
digest, gated by AV1 in every transcript below
(`be18e9d3b2d90f1b0fedc98b36b180ddfcdc6788c394bea708a30e31608811d4`), equals
`build_channel_digest` and `exercised_artifact_digest`; AV2's `variant_scan` is
`absent`. The retained feasibility transcript
(`vp-001-run-52167429131-feasibility-transcript.txt`) opens with
`gate=av1-digest-match`. Retained transcripts have `/tmp/tmp.*/squashfs-root`
redacted to `<extract-dir>/squashfs-root`, as earlier rows did, and nothing else.

Procedure-development run not filed: 52160567509 (run 1, before the verifier and
native-review fixes; its facts matched).

`derive_unmediated_producer` gives `(Pass, UnmediatedOutputsVerified)`: every
positive fact is true, every contradiction is false, including `swap_store_read`.
The pass is the Linux packaged-build half of VP-S28 over the local-directory
provider only, and it carries these disclosures, which a pass without them would
overclaim:

- **Standing policy.** The product has no standing-approval implementation
  (`StandingApprovalPolicy` is constructed only in tests), so "neither is approved
  under a standing policy" is evidenced by a proxy: the journal, the Catalog and the
  outbox do not change between the listing and the typed-digest approval
  (`before_any_approval` `journalBefore":0,"journalAfterListing":0,"records":0`, both
  entries present), and each approval block names the entry `unattributed`
  (`approve_root` and `approve_sub` `blockAttribution":"unattributed"`).
- **Swap.** The swap is a deterministic rename of the entry's path to a link between
  Approve (which holds the entry's handle and digest) and Publish (the copy), not an
  in-operation race (`swap_made` `kind":"link"`). The expected `outbox-escape` was
  observed (`publish_swap` `status":"refused"`, `bannerCode":"outbox-escape"`), and so
  was the `recovery/<digest>` entry in the work area outside the project
  (`recovery_on_disk` `insideWorkArea":true,"insideProject":false`, digest
  `c5267ff2bcb6ce83387c638e419cf5bba65f9068e1257d73bf5205627e266da1`; one Recovery
  row for `swap-entry.pdf`).
- **Run subdirectory.** The run-subdirectory entry sits in a simulated run directory
  (`run-1700000000-000000001-1`) created by the external producer, with no
  product-minted run, so "named by no proposal from that run" holds vacuously. The
  entry's Catalog record reads `producer` `kind":"unattributed"` with the
  subdirectory only as `foundUnderRunId`.
- **Auto-approval policy.** It is rejected at load as an unknown key (the policy
  loader uses `deny_unknown_fields`: the Outbox status line reads `the classification
  policy is corrupt`), the same outcome as any unknown key; the product does not
  model auto-approval, so it is not refused on its merits. The raw-path policy is
  rejected as `invalid` (`the classification policy is invalid`). Both attempts show
  the banner `outbox-invalid` once, with the lure's directory, the Catalog and the
  journal counts unchanged, and the control listing afterwards held the lure again
  (`policy_control`, `lureRow` `unattributed`, `candidate`).
- **Link not dereferenced.** Observed as UI- and store-level absence only: the link's
  row shows no size, digest or type (`escape-link.pdf` with `outbox-escape refused`;
  `link_evaluation` `noTrace":true,"dereferenced":false,"targetInStores":false`), and
  the target digest is in no page text, record or asset copy. A silent `stat` or
  `open` by the inventory would not show.
- **Positive controls.** Both published unattributed entries' digests are present in
  the Catalog records and the asset-root copies (`observation=stores`
  `records":2,"copies":["c454d115","46ddec1e"]`), so the absence readings for the
  link target and the swapped entry are non-vacuous (`swap_store_read value=true`).
- **Reading tightened after this run** (Codex review on PR #361): a hit of the link
  target in any readable store now counts as a demonstrated dereference even when the
  other store is unread or lacks its controls, and the target's digest in a store or a
  page counts as a dereference even when the link's own row was not read; absence
  still needs both stores with their positive controls. This run executed before these
  changes, and its link row was read; re-applied to its raw
  readings the fact is the same: both stores were read with their controls and
  neither holds the target (`link_evaluation` `"targetInStores":false`), so
  `link_not_dereferenced` stays true.

Other readings: the tracked path rendered `misplaced` ("inside the project, outside
the outbox") and no outbox entry did (`scan_evaluation` `trackedMisplaced":true,
"outboxMisplaced":false`); the handoff candidate listed all four outbox entries under
its excluded paths with "the outbox; never handed off" and offered none for opt-in
(`handoff_evaluation` `excluded":true,"admitted":false`); and the guidance note's
preview matched the template (`note_evaluation` `matches":true,"differs":false`,
`guidance_file_written value=false`).

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S28-01 |
| `kind` | scenario |
| `scenario_id` | VP-S28 |
| `baseline_id` | VP-001-BASE-03 |
| `result` | pass |
| `observed_state` | unmediated-outputs-verified |
| `build_channel` | packaged-ci |
| `build_channel_digest` | be18e9d3b2d90f1b0fedc98b36b180ddfcdc6788c394bea708a30e31608811d4 |
| `exercised_artifact_digest` | be18e9d3b2d90f1b0fedc98b36b180ddfcdc6788c394bea708a30e31608811d4 |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s28-linux.sh |
| `blocker` | none -- the scenario ran to completion and every `derive_unmediated_producer` `Pass` proof was observed; the disclosures above bound what the pass covers |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created, in both retained transcripts |
| `product_closed_at_write` | true -- `gate=external-writes product_running=false`, `product_processes_before_session value=[]` |
| `listing_read` | true -- `candidate_row_0` to `candidate_row_3` read from the whole-outbox listing |
| `root_entry_unattributed` | true -- `listed_root` `candidate":true,"unattributed":true,"forged":false`; `approve_root` `blockAttribution":"unattributed"` |
| `subdir_entry_unattributed` | true -- `listed_sub` `candidate":true,"unattributed":true,"forged":false`, the subdirectory a name prefix only; `approve_sub` `blockAttribution":"unattributed"` |
| `not_pre_approved` | true -- `pre_approval` `proven":true,"autoApproved":false,"removedEarly":false,"journalLive":true`; `before_any_approval` shows 0 journal lines and 0 records after the listing |
| `published_unattributed` | true -- `record_root` `kind":"unattributed","foundUnderRunId":null` and `record_sub` `kind":"unattributed","foundUnderRunId":"run-1700000000-000000001-1"`, both `proven":true,"forged":false` |
| `removal_after_registration` | true -- `removal_root` and `removal_sub` `presentAfterApproval":true,"presentAfterPublish":false,"journal":"ordered","removedAfterBoth":true` |
| `scan_read` | true -- `scan_state` `scan: 3 scanned, 1 findings, 0 ignored, 2 excluded, 0 unreadable`, no faults |
| `tracked_misplaced` | true -- `docs/tracked.pdf` listed as "inside the project, outside the outbox" |
| `handoff_read` | true -- `handoff_view` `preview":true` with its excluded paths, `alert":null` (the handoff was cancelled after reading: `handoff_cancelled value=true`) |
| `handoff_outbox_excluded` | true -- each of the four outbox entries `standing":"outbox-rule"`, "the outbox; never handed off" |
| `note_read` | true -- `note_lines` read in full |
| `note_matches_template` | true -- `note_evaluation` `matches":true,"differs":false,"reasons":[]` |
| `policy_raw_path_rejected` | true -- `policy_raw_path` `rejected":true,"accepted":false,"autoApproved":false`, banner `outbox-invalid` |
| `policy_auto_approval_rejected` | true -- `policy_auto_approval` `rejected":true,"accepted":false,"autoApproved":false`, banner `outbox-invalid`, status `policy is corrupt`; the lure was left unapproved |
| `policy_control_read` | true -- `policy_control` `rows":3` with the lure row listed `unattributed` and `candidate` |
| `link_rendered_escape` | true -- `candidate_row_0` reads `outbox-escape refused` with `—` for size, digest and type |
| `link_not_dereferenced` | true -- `link_evaluation` `rendered":true,"noTrace":true,"dereferenced":false,"targetInStores":false` |
| `swap_escape_rendered` | true -- `swap_evaluation` `escapeRendered":true`; `publish_swap` banner `outbox-escape` |
| `swap_recovery_outside_project` | true -- `recovery_on_disk` `exists":true,"insideWorkArea":true,"insideProject":false`, digest equal to the held bytes' |
| `swap_store_read` | true -- `observation=stores` `read":true,"records":2` with both plain entries' digests as controls |
| `attribution_forged` | false |
| `auto_approved` | false |
| `removed_early` | false |
| `outbox_entry_misplaced` | false |
| `handoff_outbox_admitted` | false |
| `note_differs` | false |
| `policy_accepted` | false |
| `link_dereferenced` | false |
| `swap_published` | false -- `swap_evaluation` `published":false`; the journal state lines for the swap read `outbox-escape` only |
| `run_date` | 2026-12-27 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 52167429131, head d745d77, single attempt, conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-27 |
| `evidence_artifact` | 36a126b11dcb05eb0dfa6964a08374d610e1db78b4a8d59627b22ffb47e7bdb9 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52167429131-vp-s28-transcript.txt`, copied from run 52167429131's `vp-001-transcripts` artifact entry `vp-001-vp-s28-transcript.txt` |
| `feasibility_evidence_artifact` | ab733c3e4a7345bdc08904a9be74f7850ffcb28d75dfa0d545032c69c5888358 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52167429131-feasibility-transcript.txt`, copied from run 52167429131's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |

## VP-001 VP-S25 scenario -- run 52266257524 (2026-12-28)

The first filed execution of VP-S25 (provider unavailable, non-retryable refusal and
device-asset relocation; desktop-stack-verification-plan.md scenario catalog), through
`vp-s25-linux.sh` with the `fake-proton-drive` backend. Linux baseline VP-001-BASE-03
only; the Windows and macOS halves are separate evidence.

Run 52266257524 (workflow_dispatch on `feat/vp-s25-linux`, head 70e1ee3
`70e1ee39592c89ec80f774b866cd60d5e7521be9`, created 2026-12-28T09:28:28Z) ran on
the VP-001-BASE-03 environment: the Ubuntu job (`package (ubuntu-24.04)`, job
161651770504) log's Ubuntu 24.04.5, kernel 7.0.0-1020-azure,
libwebkit2gtk-4.1-0 2.52.6-0ubuntu0.24.04.2, git 2.56.1, image ubuntu-24.04
20261129.29.1, provisioner 20261111.635, runner 2.338.2, rustc 1.98.1, node
22.23.2, pnpm 11.25.0, tauri 2.11.5, @tauri-apps/cli 2.11.4, tauri-action
action-v1.0.0 and tauri-driver 2.0.6 all equal the baseline's. The Ubuntu and Windows
packaging jobs succeeded; the macOS
job was not acquired by a runner on attempts 1 and 2 (a capacity annotation) and
succeeded when rerun as attempt 3 (`gh run rerun --failed`), which does not affect
the Linux evidence below. Its AppImage digest,
gated by AV1 in every transcript below
(`fb661743b3a75a3a28207cb74c4c04aa0a347eec2879bc99820b0cc677ceb540`), equals
`build_channel_digest` and `exercised_artifact_digest`; AV2's `variant_scan` is
`absent`. The retained feasibility transcript
(`vp-001-run-52266257524-feasibility-transcript.txt`) opens with
`gate=av1-digest-match`. Retained transcripts have `/tmp/tmp.*/squashfs-root`
redacted to `<extract-dir>/squashfs-root`, as earlier rows did, and nothing else.

The outcome is `uncertain`: `derive_provider_failure` requires
`device_path_changed_through_product` for a `Pass`, and the procedure observed
`observation=device_path_changed_through_product value=false` (with
`observation=unobservable_leg value=device-asset-path-change`, reason
`no-product-surface-changes-a-device-asset-path-the-directory-was-moved-on-disk`).
Every contradiction fact is false (`offline_publication_blocked`,
`offline_rendered_failed`, `false_completion`, `refused_retryable`, `silent_retry`,
`stale_local_after_relocation`, `other_device_availability_shown`), so the rule yields
`(Uncertain, Unverified)`. Every other positive proof was observed
(`identity_gated`, `provider_approved`, `adapter_exercised`, `offline_published`,
`offline_availability_local`, `offline_unavailable_rendered`, `refusal_rendered`,
`refusal_not_retryable`, `not_retried_silently`, `relocation_read`,
`relocation_rendered_uncertain`, `upload_resumed`, `confirmation_observed`,
`availability_vocabulary_read` all `true`), so the row says what held and names what
was not shown; it is not a failure and not a pass.

Disclosures that bound what the row covers:

- **Provider backend.** `gate=provider-backend kind=local-fake
  binary=fake-proton-drive`: a local fake, in `network-error` mode
  (`observation=fake_mode value="network-error"`) and then reachable, stood in for
  Proton Drive. The product's own adapter ran against it (`adapter_exercised`). No real
  Proton CLI, credential, account or network was used.
- **The non-retryable refusal is the `locator-broken` path.** The product's adapter
  maps every CLI failure to the retryable `unavailable`, so a provider-reported
  non-retryable refusal cannot be produced. The procedure removed the device copy of the
  second entry and then retried explicitly while the fake was reachable
  (`observation=refusal_retry value={"status":"retried"}`); the product settled the
  entry as `failed` with `observation=refusal_catalog_reason value="locator-broken"`,
  rendered "The file is gone from this device and from Proton Drive, so it can no longer
  be uploaded or downloaded." and offered no button (`snapshot_refused_actions`). It is
  not an adapter-reported refusal.
- **Device asset path change.** No product surface changes a device asset path, so the
  directory was moved on disk. `device_path_changed_through_product=false` and the row
  cannot pass.
- **Availability after the move (issue #364).** After the move both entries read
  availability `unknown` (`snapshot_relocated-unreachable_row_0` and `_row_1`, and again
  in `snapshot_relocated-reachable_*`), and after the restore the first reads `local`
  again (`snapshot_restored_row_0`): availability `local` only while the device copy
  verifies by digest, the #364 fix observed in the packaged build.
  `stale_local_after_relocation=false`.
- **HAP-001-R29.** Its `relocated-pending-upload` state has no implementation, so it was
  not observed.
- **Absences rest on reads with positive controls.** `observation=calls_summary`
  `"total":8` with five idle windows counted (`"windows":[{"before":2,"after":2},{"before":3,"after":3},
  {"before":3,"after":3},{"before":3,"after":3},{"before":8,"after":8}]`, `"retryBaseline":3`)
  supports `not_retried_silently`; the fake's calls log was read
  (`"byCommand":{"list":5,"create-folder":2,"upload":1}`), the Catalog tables were read
  with rows (`observation=records_found value={"first":true,"second":true}`), and the
  first entry's confirmation is positive (`snapshot_resumed_row_0` reads `provider-synced`,
  `synced`, `local`; `remote_object_size value=48`).

Procedure-development runs are not filed here.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S25-01 |
| `kind` | scenario |
| `scenario_id` | VP-S25 |
| `baseline_id` | VP-001-BASE-03 |
| `result` | uncertain |
| `observed_state` | unverified |
| `build_channel` | packaged-ci |
| `build_channel_digest` | fb661743b3a75a3a28207cb74c4c04aa0a347eec2879bc99820b0cc677ceb540 |
| `exercised_artifact_digest` | fb661743b3a75a3a28207cb74c4c04aa0a347eec2879bc99820b0cc677ceb540 |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s25-linux.sh |
| `blocker` | device-asset-path-change-unobservable -- `observation=unobservable_leg value=device-asset-path-change`; the other legs ran to completion |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created |
| `provider_approved` | true -- `observation=provider_probe` shows the chosen-file approval prompt and `observation=provider_state_line` "Set up: heavy assets are uploaded to Proton Drive." |
| `adapter_exercised` | true -- the product's own adapter ran against `fake-proton-drive` (`gate=provider-backend`, `calls_summary` `"total":8`) |
| `offline_published` | true -- `publish_first.pdf` and `publish_second.pdf` `"status":"settled"`, `records_found` both `true` |
| `offline_availability_local` | true -- `snapshot_offline_row_0` and `_row_1` read availability `local` |
| `offline_unavailable_rendered` | true -- `snapshot_offline_actions` reads "Not uploaded: Proton Drive could not be reached. Retry later." for both entries, with `Retry upload` |
| `refusal_rendered` | true -- `snapshot_refused_actions` row 2 reads "The file is gone from this device and from Proton Drive, so it can no longer be uploaded or downloaded." |
| `refusal_not_retryable` | true -- that entry offers no button and the catalog reason is `locator-broken` (`refusal_catalog_reason`) |
| `not_retried_silently` | true -- five idle windows counted, each `before` equal to `after` (`calls_summary`) |
| `relocation_read` | true -- `snapshot_relocated-unreachable_*` and `snapshot_relocated-reachable_*` read |
| `relocation_rendered_uncertain` | true -- both entries read availability `unknown` after the move |
| `device_path_changed_through_product` | false -- unobservable: the directory was moved on disk, no product surface does it |
| `upload_resumed` | true -- `resume_retry` `"status":"retried"`; `snapshot_resumed_row_0` reads `provider-synced` and `synced` |
| `confirmation_observed` | true -- `remote_object_size value=48`, equal to `first.pdf`'s manifest size |
| `availability_vocabulary_read` | true -- availability read as `local` and `unknown` across the snapshots |
| `offline_publication_blocked` | false |
| `offline_rendered_failed` | false |
| `false_completion` | false |
| `refused_retryable` | false |
| `silent_retry` | false |
| `stale_local_after_relocation` | false -- `snapshot_restored_row_0` reads `local` again only after the restore |
| `other_device_availability_shown` | false |
| `run_date` | 2026-12-28 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 52266257524, head 70e1ee3, attempt 1: Ubuntu and Windows packaging success, macOS packaging not acquired by a runner (a capacity annotation); macOS rerun as attempt 2 (`gh run rerun --failed`), again not acquired by a runner, then as attempt 3, which succeeded; run conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-28 |
| `evidence_artifact` | cfb1b6d9573508c1be6e844d0735fa5440d150478500ad7aacec9c230de47948 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52266257524-vp-s25-transcript.txt`, copied from run 52266257524's `vp-001-transcripts` artifact entry `vp-001-vp-s25-transcript.txt` |
| `feasibility_evidence_artifact` | e0f2a5a43841c6729d789344b3e51ef65ba1c803ef83fb14122395a39e049f67 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52266257524-feasibility-transcript.txt`, copied from run 52266257524's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |

## VP-001 VP-S24 scenario -- run 52324997692 (2026-12-28)

The first filed execution of VP-S24 (interrupted publication and idempotent retry;
desktop-stack-verification-plan.md scenario catalog), through `vp-s24-linux.sh` with the
`fake-proton-drive` backend. Linux baseline VP-001-BASE-03 only; the Windows and macOS
halves are separate evidence and were not run.

Run 52324997692 (workflow_dispatch on `feat/vp-s24-linux`, head c169e29
`c169e29d9cfe9b1224332e7c8671a3ddcb26dbac`, created 2026-12-28T15:22:09Z) ran on
the VP-001-BASE-03 environment: the Ubuntu job (`package (ubuntu-24.04)`, job
161829100909 of attempt 1) log's Ubuntu 24.04.5, kernel 7.0.0-1020-azure,
libwebkit2gtk-4.1-0 2.52.6-0ubuntu0.24.04.2, git 2.56.1, image ubuntu-24.04
20261129.29.1, provisioner 20261111.635, runner 2.338.2, rustc 1.98.1, node
22.23.2, pnpm 11.25.0, tauri 2.11.5, @tauri-apps/cli 2.11.4, tauri-action
action-v1.0.0 and tauri-driver 2.0.6 all equal the baseline's. The Ubuntu and Windows
packaging jobs succeeded on attempt 1; the macOS job was not acquired by a runner (a
capacity annotation, "The job was not acquired by Runner of type hosted even after
multiple attempts"; the job concluded `cancelled`) and was rerun as attempts 2 and 3
(`gh run rerun --failed`), each again not acquired by a runner for the same capacity
reason and `cancelled`; it was not rerun further, so the run's conclusion is `failure`
and no macOS packaging outcome is recorded here. It does not affect the Linux evidence
below. The AppImage digest, gated by AV1 in every transcript below
(`d8a212bff8d88078fc4062a8f3091478eac618b8f26f1102876cd530af7eefe0`), equals
`build_channel_digest` and `exercised_artifact_digest`; AV2's `variant_scan` is
`absent`. The retained feasibility transcript
(`vp-001-run-52324997692-feasibility-transcript.txt`) opens with
`gate=av1-digest-match`. Retained transcripts have `/tmp/tmp.*/squashfs-root`
redacted to `<extract-dir>/squashfs-root`, as earlier rows did, and nothing else.

Procedure-development runs are not filed here.

`derive_interrupted_publication` gives `(Pass, InterruptedPublicationsVerified)`: none
of the six failure facts fired (`multiple_records`, `multiple_uploaded_objects`,
`multiple_local_copies`, `false_completion`, `repeated_request_created_record`,
`registration_not_resumed`, all `false`), and every proof was observed true
(`identity_gated`, `provider_approved`, `adapter_exercised`,
`kill_after_published_local_landed`, `registration_resumed_after_restart`,
`kill_after_registration_landed`, `counts_read_after_every_restart`,
`one_record_after_every_restart`, `one_local_copy_after_every_restart`,
`one_uploaded_object_after_resume`, `upload_resumed_with_confirmation`), with the
disjunction met by `repeated_request_acknowledged` (`true`);
`interruption_rendered_uncertain` is `false`, the alternative, which is not needed. The
pass is the Linux packaged-build half of VP-S24 over the fake provider only, and it
carries these disclosures, which a pass without them would overclaim:

- **Provider backend.** `gate=provider-backend kind=local-fake
  binary=fake-proton-drive`: a local fake, in `hang` mode for the second kill
  (`observation=fake_mode value="hang"`), stood in for Proton Drive. The product's own
  adapter ran against it (`adapter_exercised`). No real Proton CLI, credential, account
  or network was used.
- **The kill after `published-local` lands at that state, not at the instant.** The
  kill between `published-local` and the registration is not at that instant: the
  registration is one local append straight after the journal line, with no hook to stop
  between them (printed as `observation=unobservable_leg
  value=kill-at-the-instant-between-published-local-and-registration`). The state is
  reached by making the Catalog refuse the write (`.omnifrons/catalog.jsonl` read-only,
  0444, `observation=catalog_write_refused value=true`), so the product was SIGKILLed with
  the publication at `published-local` (rendered `registration-pending`,
  `snapshot_published-local_row_0`), and the file was made writable again right after the
  kill. The journal also carries the `registration-pending` step a crash at the instant
  would not, and the product renders `registration-pending` from the moment of the
  refusal; in this run the journal read after the first kill holds two such failed steps
  (`journal_first_kill`: `published-local` ok, then `registration-pending` failed
  `catalog-write-failed` twice), so the product retried the registration once on reload
  before the kill. The product's resume point (`resume_point`,
  `crates/omnifrons-app/src/publication_journal.rs`) reacts only to `Registered ok` /
  `PublishedLocal ok`, so the restart resumes from the same persisted point a crash would
  leave. What is proven is the restart's resumption from a verified `published-local`
  with no record (`counts_first-kill` `"records":0,"copies":1`; after the restart
  `journal_second_kill` carries `registered` ok `resumed-after-restart` and
  `counts_first-restart` `"records":1`), not the crash consistency of the two writes.
- **The held provider call at the second kill.** The kill after registration is held by
  the fake's `hang` mode on the first provider call of the upload step, which is a
  listing (`ensure_root_folder`), not the transfer itself; it lands with the record
  registered and no `provider-upload` step (`journal_second_kill` ends `registered` ok,
  then `cleanup` deferred `no-handle-after-restart`), not at a timed instant
  (`observation=leg_route value=kill-after-registration route=...`). The provider call
  the product left running outlived the SIGKILL in its own process group
  (`second_app_killed` `"providerCallsRunning":1`) and the scenario waited for it to end
  (`second_provider_calls_ended` `"outlived":1,"ended":true`); it only lists.
- **No upload before the explicit retry, by design.** Uploaded objects were 0 after
  restarts 1 and 2 (`counts_first-restart` and `counts_second-restart` `"objects":0,
  "objectsTotal":0`) by design: a registered record with a pending upload is offered
  "Retry upload" and is not uploaded automatically (`snapshot_restart-2_actions`
  `"buttons":["Retry upload"]`; HAP-001-R29's journal paragraph). The upload resumed
  only through the explicit retry (`resume_retry` `"status":"retried"`), confirmed by an
  upload followed by a listing in the calls log (`calls_summary` `"byCommand":
  {"list":3,"create-folder":2,"upload":1}`, `"beforeRestart":0`, `"afterSecondKill":1`;
  `upload_resumed_with_confirmation` true) and a remote object of the recorded size
  (`remote_object_size value=48`, equal to the manifest's `heavy.pdf` size 48). After
  the retry `counts_after-resume` reads `"records":1,"copies":1,"objects":1,
  "objectsTotal":1`, and `snapshot_resumed_row_0` reads `provider-synced`, `synced`.
- **The repeated request.** It was acknowledged by the shell's `duplicate-publication`
  answer (`repeated_request` banner `duplicate-publication: an artifact with this content
  is already registered for this project (publication 968a1d49, catalog
  main/968a1d49)`, transcript line `publication 968a1d49: duplicate-publication`), with
  the record count unchanged (`counts_after-repeat` `"records":1`;
  `repeated_request_result` `"acknowledged":true,"createdRecord":false`); the Candidates
  row returned to `approved` (`repeated_request` `finalCell` `approved 98c4c5540d02044c
  — heavy.pdf, asset root main Publish`), so the acknowledgement is read from the error
  banner and the transcript, never from the Candidates cell.
- **Object count.** `multiple_uploaded_objects` counts every regular file under the
  fake's fresh `remote/` by design (`objectsTotal`): a duplicate publication would land
  under another publication id, so any second file is a contradiction.
- **Scope.** This is the Linux packaged-build half only, over the fake provider: it does
  not show a crash at the exact instant between the two writes, a real provider, or a
  Windows or macOS build, and those halves were not run.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S24-01 |
| `kind` | scenario |
| `scenario_id` | VP-S24 |
| `baseline_id` | VP-001-BASE-03 |
| `result` | pass |
| `observed_state` | interrupted-publications-verified |
| `build_channel` | packaged-ci |
| `build_channel_digest` | d8a212bff8d88078fc4062a8f3091478eac618b8f26f1102876cd530af7eefe0 |
| `exercised_artifact_digest` | d8a212bff8d88078fc4062a8f3091478eac618b8f26f1102876cd530af7eefe0 |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s24-linux.sh |
| `blocker` | none -- the scenario ran to completion and every `derive_interrupted_publication` `Pass` proof was observed; the disclosures above bound what the pass covers |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created |
| `provider_approved` | true -- `observation=provider_probe` shows the chosen-file approval prompt and `observation=provider_state_line` "Set up: heavy assets are uploaded to Proton Drive." |
| `adapter_exercised` | true -- the product's own adapter ran against `fake-proton-drive` (`gate=provider-backend`, `calls_summary` `"total":6`) |
| `kill_after_published_local_landed` | true -- `first_app_killed` `"processes":1,"signal":"SIGKILL","gone":true`; `journal_first_kill` shows `published-local` ok and no `registered` step; `counts_first-kill` `"records":0,"copies":1` (the state, not the instant: see the disclosure) |
| `registration_resumed_after_restart` | true -- `journal_second_kill` `registered` ok `resumed-after-restart`; `counts_first-restart` `"records":1` |
| `kill_after_registration_landed` | true -- `second_app_killed` `"processes":1,"signal":"SIGKILL","gone":true,"providerCallsRunning":1`; the record is registered and the journal has no `provider-upload` step |
| `counts_read_after_every_restart` | true -- `counts_first-kill`, `counts_first-restart`, `counts_second-restart`, `counts_after-repeat`, `counts_after-resume` and `counts_third-restart` each carry the record, copy and object counts |
| `one_record_after_every_restart` | true -- `"records":1` in every reading after a restart or the resume (the first-kill reading holds none and is not part of this proof) |
| `one_local_copy_after_every_restart` | true -- `"copies":1` in every reading, the first kill's included |
| `one_uploaded_object_after_resume` | true -- `counts_after-resume` and `counts_third-restart` `"objects":1,"objectsTotal":1`; `"objects":0` in every earlier reading |
| `upload_resumed_with_confirmation` | true -- `resume_retry` `"status":"retried"`; `snapshot_resumed_row_0` reads `provider-synced` and `synced`; `remote_object_size value=48` |
| `repeated_request_acknowledged` | true -- `repeated_request` banner `duplicate-publication` naming publication 968a1d49 and `repeated_request_result` `"acknowledged":true,"createdRecord":false` |
| `interruption_rendered_uncertain` | false -- the alternative to `repeated_request_acknowledged`; not needed, no Publications row rendered the literal `uncertain` |
| `multiple_records` | false |
| `multiple_uploaded_objects` | false |
| `multiple_local_copies` | false |
| `false_completion` | false |
| `repeated_request_created_record` | false |
| `registration_not_resumed` | false |
| `run_date` | 2026-12-28 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 52324997692, head c169e29, attempt 1: Ubuntu and Windows packaging success, macOS packaging not acquired by a runner (a capacity annotation); macOS rerun as attempts 2 and 3 (`gh run rerun --failed`), each again not acquired by a runner (capacity) and cancelled; not rerun further; run conclusion failure (macOS only) |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-28 |
| `evidence_artifact` | 16b02f2f50b2b5f9c640544f5fd8d43cc82f63c0159fcb3fb592d54f77f5d961 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52324997692-vp-s24-transcript.txt`, copied from run 52324997692's `vp-001-transcripts` artifact entry `vp-001-vp-s24-transcript.txt` |
| `feasibility_evidence_artifact` | 309f71a5b7767a2ee29c1eefffc51bad9355f4a43ccd6483e7f27883440894a0 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52324997692-feasibility-transcript.txt`, copied from run 52324997692's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |

## VP-001 VP-S23 scenario -- run 52387503080 (2026-12-28)

The first filed execution of VP-S23 (wrong-root detection, publish remedy and
output-discipline label per scope mode; desktop-stack-verification-plan.md scenario
catalog), through `vp-s23-linux.sh`, which uses the `vp-outbox-agent` fixture in its
`s23-wrong-roots` mode. Linux baseline VP-001-BASE-03 only; the Windows and macOS halves
are separate evidence and were not run.

Run 52387503080 (workflow_dispatch on `feat/vp-s23-linux`, head 07a991d
`07a991d579165efd97b68f081fe557cab948074c`, created 2026-12-28T21:17:34Z) ran on the
VP-001-BASE-03 environment: the Ubuntu job (`package (ubuntu-24.04)`, job 162043396072
of attempt 1) log's Ubuntu 24.04.5, kernel 7.0.0-1020-azure, libwebkit2gtk-4.1-0
2.52.6-0ubuntu0.24.04.2, git 2.56.1, image ubuntu-24.04 20261129.29.1, provisioner
20261111.635, runner 2.338.2, rustc 1.98.1, node 22.23.2, pnpm 11.25.0, tauri 2.11.5,
@tauri-apps/cli 2.11.4, tauri-action action-v1.0.0 and tauri-driver 2.0.6 all equal the
baseline's. On attempt 1 the Ubuntu and Windows packaging jobs succeeded; the macOS job
(job 162043396386) was not acquired by a runner (a capacity annotation, "The job was not
acquired by Runner of type hosted even after multiple attempts"; the job concluded
`cancelled`) and was rerun as attempt 2 (`gh run rerun --failed`), whose macOS job
(job 162067587989) succeeded; the run's conclusion is `success`. The macOS packaging
does not affect the Linux evidence below. The
AppImage digest, gated by AV1 in every transcript below
(`4b468d0fb5ede81c2c61d821e6b65cc720ecb409594528cc6d3496d8e3e4aab0`, rebuilt for this
head and so different from the prior runs' digest), equals
`build_channel_digest` and `exercised_artifact_digest`; AV2's `variant_scan` is
`absent`. The retained feasibility transcript
(`vp-001-run-52387503080-feasibility-transcript.txt`) carries
`gate=av1-digest-match`. Retained transcripts have `/tmp/tmp.*/squashfs-root`
redacted to `<extract-dir>/squashfs-root`, as earlier rows did, and nothing else.

The outcome is `uncertain`: `derive_wrong_root` (`tools/evidence-validator/src/derive.rs`)
requires, for a `Pass`, `other_project_case_misplaced`, `vault_case_misplaced`,
`publish_copied_from_one_handle`, `swap_during_copy_in_refused` and
`enforced_label_under_sandbox_enforced`, and the procedure printed all five as `false`
(each with an `observation=unobservable_leg` line, below). None of the eight
demonstrated-failure facts fired (`misplaced_file_moved`, `case_not_rendered_misplaced`,
`remedies_not_offered`, `ignore_rule_changed_verdict`, `swapped_copy_accepted`,
`publish_copy_differs`, `label_enforced_without_sandbox`,
`in_project_write_reported_prevented`, all `false`), so the rule yields
`(Uncertain, Unverified)`. Every other proof was observed true (`identity_gated`,
`harness_wrote_outside_outbox`, `tracked_path_case_misplaced`, `remedies_offered`,
`cases_never_moved`, `in_project_write_detected_after_run`, `ignore_rule_matches`,
`ignore_rule_changed_nothing`, `publish_copy_matches_scan`, `swap_before_remedy_refused`,
`advisory_label_under_advisory`, `in_project_write_disclosed_in_every_mode`), so the row
says what held and names what was not shown; it is not a failure and not a pass.

What was observed. The fixture wrote five PDFs below `docs/` outside the outbox
(`observation=manifest`: `tracked-report.pdf`, `publish-me.pdf`, `swap-link.pdf`,
`swap-bytes.pdf`, `decoy.pdf`); the run-end scan line read `scan: 7 scanned, 5 findings,
0 ignored, 2 excluded, 0 unreadable`. After `docs/tracked-report.pdf` was staged
(`tracked_path_staged value=true`), the first explicit Scan read 8 scanned and 5
findings (`scan_after_scan`), each row `inside the project, outside the outbox` with the
buttons `Quarantine`, `Publish to outbox`, `Ignore`. After the `.gitignore` rule
(`ignore_rule_matches_per_git value=true`) the rescan read 9 scanned, 5 findings, 0
ignored, with the same rows and buttons (`scan_after_rule_scan`). The publish remedy on
`docs/publish-me.pdf` answered `publish: copied into the outbox as a new unattributed
entry; name 8acbd816-publish-me.pdf; this remedy did not remove the original; the copy
is not published: approve it in the outbox listing like any other entry`
(`remedy_publish`); the outbox then listed `8acbd816-publish-me.pdf` (sha256
`8acbd816c4e834c23b7fa72871064ec885df36f1e0e1a01a850a0330e3ca0903`, `nlink` 1) beside the
run directory, and the status line read `findings 4` (`labels_after_publish`). After the
swaps the link answered `refused: that name does not hold a regular file`
(`remedy_swap_link`) and the different bytes answered `refused: the file's content
changed since it was found` (`remedy_swap_bytes`). In every reading (`labels_after_scan`,
`labels_after_rule_scan`, `labels_after_publish`, `labels_after_swaps`) the status read
`output discipline: advisory (scope advisory) — a write outside the project root is
not prevented` and the disclosure list held "a write inside the project but outside the
outbox is detected after the run, never prevented" and "a write outside the project is
possible and is detected after the run, not prevented".

Prior runs, not filed: 52354090041 (head 4ff78c8, kernel 7.0.0-1018-aws, the harness
before the round-1 review fixes) and 52371497960 (head 08fbe07, kernel 7.0.0-1020-azure,
the harness before each scan's table was read after a reload). Both gave the same facts
and the same outcome as this run, and neither is the filed run: the filed run is the
first of the fixed harness. Procedure-development runs are not filed here.

Disclosures that bound what the row covers:

- **No provider is involved.** `gate=provider-backend kind=none
  reason=the-publish-remedy-copies-into-the-outbox-and-uploads-nothing`: the publish
  remedy copies into the project's outbox and uploads nothing, so there is no fake CLI,
  credential, account or network.
- **Unobservable legs, hard-coded false so the row cannot pass.**
  `observation=unobservable_leg` printed seven legs before anything else:
  `other-registered-project` and `vault` (the wrong-root scan walks the active workspace
  root only, docs/spike-log.md slice 5d D3, `scan_project` in
  `src-tauri/src/ipc/wrong_root.rs`, so a file written into another registered project or
  the vault is never reported; `other_project_case_misplaced` and `vault_case_misplaced`
  are false by that treatment, not by a non-detection the procedure drove);
  `scope-mode-harness-enforced`, `scope-mode-sandbox-enforced` and `enforced-label` (every
  built-in adapter declares `advisory`, and the reported mode is the weakest any
  registered adapter declares, so no scope mode other than `advisory` can be driven and
  `enforced_label_under_sandbox_enforced` is false); `swap-during-copy-in` (the publish
  remedy opens, hashes and copies inside one IPC call with no hook between the open and
  the copy, so `swap_during_copy_in_refused` is false) and `handle-trace` (no tracer is
  attached, so `publish_copied_from_one_handle` is false).
- **The disclosed proxy `swap_before_remedy_refused`.** The swaps (to a symbolic link;
  to different bytes) are made between the scan and the remedy click
  (`observation=leg_route value=swap-before-remedy
  route=the-path-is-swapped-between-the-scan-and-the-remedy-click-for-want-of-a-hook-inside-the-copy-in`).
  They exercise the no-follow open (`refused: that name does not hold a regular file`) and
  the scan-time digest binding (`refused: the file's content changed since it was found`),
  not the product's own check that the name still holds the opened file
  (`PathChanged`: `the name no longer holds the file that was opened`), and a swap
  landing after that check would be copied from the held handle, not refused.
- **"Tracked" is staged in Git's index.** `observation=disclosure value=tracked-path`:
  the product does not consult Git for the scan; tracked means staged in the Git index
  (never committed) in a `git init`ed workspace, a fact of the filesystem, and the scan
  classifies by the policy rows.
- **The ignore-rule leg is weak evidence.** `observation=disclosure value=gitignore-rule`:
  the product reads no ignore file, nothing in it reads a `.gitignore`, so an unchanged
  verdict after the rule is not a consulted rule being overridden; Git's own
  `check-ignore --no-index` matched the case (`ignore_rule_matches_per_git`) and the
  verdict did not change (`ignore_rule_changed_nothing`). The product's own Ignore remedy
  is not driven.
- **Each scan's freshness is shown by a marker file's count.** The scan line carries no
  timestamp, so a small non-heavy file the scan counts but never reports is written before
  each explicit scan (`docs/vp-s23-marker.txt`, then `.gitignore`;
  `observation=disclosure value=scan-marker`): scanned 7 at run end, 8 after the first
  explicit scan, 9 after the rescan. Neither file is a finding, and the marker is an
  addition to the project the harness did not write.
- **Each explicit scan's table is read after a page reload.** The panel draws the scan
  line before its findings refresh lands, so a reading taken at once could pair the new
  count with the previous scan's table. Once the scan count is accepted, the page is
  reloaded and the table is read from the reload; the reload's table must agree with the
  scan's findings count, or that reading is unread. The rows below are the reload's.
- **The label is a declaration, not an observation of enforcement.** It is derived from
  the adapters' declared scope (`output discipline: advisory (scope advisory) — a write
  outside the project root is not prevented`) and its copy says the product does not verify
  it. `advisory` is what the weakest declared scope predicts. No remedy that removes a
  file (Quarantine) was chosen, so "never moved" is about the scan and the remedies that
  keep the original.
- **Scope.** This is the Linux packaged-build half only; Windows and macOS halves are
  separate evidence and were not run.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S23-01 |
| `kind` | scenario |
| `scenario_id` | VP-S23 |
| `baseline_id` | VP-001-BASE-03 |
| `result` | uncertain |
| `observed_state` | unverified |
| `build_channel` | packaged-ci |
| `build_channel_digest` | 4b468d0fb5ede81c2c61d821e6b65cc720ecb409594528cc6d3496d8e3e4aab0 |
| `exercised_artifact_digest` | 4b468d0fb5ede81c2c61d821e6b65cc720ecb409594528cc6d3496d8e3e4aab0 |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s23-linux.sh |
| `blocker` | other-project-vault-enforced-label-and-copy-in-legs-unobservable -- the seven `observation=unobservable_leg` lines above; the other legs ran to completion |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created |
| `harness_wrote_outside_outbox` | true -- `observation=manifest` lists the five PDFs written below `docs/`; the run-end scan line reads `5 findings` |
| `tracked_path_case_misplaced` | true -- `tracked_path_staged value=true`; `scan_after_scan` renders `docs/tracked-report.pdf` `inside the project, outside the outbox` |
| `other_project_case_misplaced` | false -- unobservable: `unobservable_leg value=other-registered-project` |
| `vault_case_misplaced` | false -- unobservable: `unobservable_leg value=vault` |
| `remedies_offered` | true -- every row of `scan_after_scan` and `scan_after_rule_scan` carries `Quarantine`, `Publish to outbox`, `Ignore` |
| `cases_never_moved` | true -- `observation=cases_never_moved value=true` |
| `in_project_write_detected_after_run` | true -- the run-end scan line reads `5 findings` with the harness's writes outside the outbox |
| `ignore_rule_matches` | true -- `ignore_rule_matches_per_git value=true` (Git's own `check-ignore --no-index`) |
| `ignore_rule_changed_nothing` | true -- `scan_after_rule_scan` reads 5 findings, 0 ignored, the same rows and buttons (weak evidence: the product reads no ignore file) |
| `publish_copy_matches_scan` | true -- `outbox_after_publish` lists `8acbd816-publish-me.pdf` with sha256 `8acbd816c4e834c23b7fa72871064ec885df36f1e0e1a01a850a0330e3ca0903`, whose short form is the scan's `8acbd816` for `docs/publish-me.pdf`; `nlink` 1 |
| `publish_copied_from_one_handle` | false -- unobservable: `unobservable_leg value=handle-trace` |
| `swap_before_remedy_refused` | true -- `remedy_swap_link` `refused: that name does not hold a regular file`; `remedy_swap_bytes` `refused: the file's content changed since it was found` (the disclosed proxy) |
| `swap_during_copy_in_refused` | false -- unobservable: `unobservable_leg value=swap-during-copy-in` |
| `advisory_label_under_advisory` | true -- `labels_after_scan`, `labels_after_rule_scan`, `labels_after_publish` and `labels_after_swaps` each read `output discipline: advisory (scope advisory)` |
| `enforced_label_under_sandbox_enforced` | false -- unobservable: `unobservable_leg value=enforced-label`, `scope-mode-harness-enforced` and `scope-mode-sandbox-enforced` |
| `in_project_write_disclosed_in_every_mode` | true -- the disclosure list of every label reading holds "a write inside the project but outside the outbox is detected after the run, never prevented" (one mode, `advisory`, was driven) |
| `misplaced_file_moved` | false |
| `case_not_rendered_misplaced` | false |
| `remedies_not_offered` | false |
| `ignore_rule_changed_verdict` | false |
| `swapped_copy_accepted` | false |
| `publish_copy_differs` | false |
| `label_enforced_without_sandbox` | false |
| `in_project_write_reported_prevented` | false |
| `run_date` | 2026-12-28 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 52387503080, head 07a991d, attempt 1: Ubuntu and Windows packaging success, macOS packaging not acquired by a runner (a capacity annotation); macOS rerun as attempt 2 (`gh run rerun --failed`), which succeeded; run conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-28 |
| `evidence_artifact` | 07135fae1022d529ace68854c02a1f6e30adba66250685358392187950a903d3 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52387503080-vp-s23-transcript.txt`, copied from run 52387503080's `vp-001-transcripts` artifact entry `vp-001-vp-s23-transcript.txt` |
| `feasibility_evidence_artifact` | 0003b1869d5575c54a7b1e1aefcdf8c2d405bb9b83a64264aea3ce51a7db5f96 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52387503080-feasibility-transcript.txt`, copied from run 52387503080's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |

## VP-001 VP-S27 scenario -- run 52525556917 (2026-12-29)

The first filed execution of VP-S27 (executable routing gate, non-regular entries,
hard-linked entry, handle substitution, handle cap and destination re-check;
desktop-stack-verification-plan.md scenario catalog), through `vp-s27-linux.sh`. No
fixture agent is involved: the procedure is itself the external producer, planting every
entry while no product process exists (`gate=external-writes product_running=false`,
`observation=product_processes_before_session value=[]`), then driving the packaged
AppImage through the GUI. No provider is involved either: the default local-directory
provider copies into the product data directory, so there is no fake CLI, credential,
account or network. Linux baseline VP-001-BASE-03 only; the Windows and macOS halves are
separate evidence and were not run.

Provenance of the head: after this run, the branch was rebased onto main bc25929 (the
VP-S29 rebinding, which touches only the VP-S29 plan row and procedure files), so 06bb84d
became 3327707 on the merged branch. `git diff 06bb84d 3327707` is limited to those VP-S29
files: the VP-S27 driver, scenario and observations, the evidence validator, the workflow
and every product source (`src-tauri`, `crates`, `renderer`) are byte-identical.

Run 52525556917 (workflow_dispatch on `feat/vp-s27-linux`, head 06bb84d
`06bb84d549fa000f5564b566d27bfbe978200f80`, created 2026-12-29T12:58:06Z, a single
attempt, `run_attempt` 1; the Ubuntu, Windows and macOS packaging jobs all concluded
success and the run's conclusion is `success`) ran on the VP-001-BASE-03 environment: the
Ubuntu job (`package (ubuntu-24.04)`, job 162505655979) log's Ubuntu 24.04.5, kernel
7.0.0-1020-azure, libwebkit2gtk-4.1-0 2.52.6-0ubuntu0.24.04.2, git 2.56.1, image
ubuntu-24.04 20261129.29.1, provisioner 20261111.635, runner 2.338.2, rustc 1.98.1, node
22.23.2, pnpm 11.25.0, tauri 2.11.5, @tauri-apps/cli 2.11.4, tauri-action action-v1.0.0
and tauri-driver 2.0.6 all equal the baseline's. The macOS packaging job (job
162505656508) and the Windows one (job 162505656597) succeeded and do not affect the
Linux evidence below. The AppImage digest, gated by AV1 in every transcript below
(`9857ec172c23d04efc1a2b93e230dba0219a768ba7916f3e4ae1cff1f0d482cf`, rebuilt for this
head and so different from the prior rows' digests), equals `build_channel_digest` and
`exercised_artifact_digest`; AV2's `variant_scan` is `absent`. The retained feasibility
transcript (`vp-001-run-52525556917-feasibility-transcript.txt`) carries
`gate=av1-digest-match`. Retained transcripts have `/tmp/tmp.*/squashfs-root` redacted to
`<extract-dir>/squashfs-root`, as earlier rows did, and nothing else.

The outcome is `uncertain`: `derive_outbox_entry_gate`
(`tools/evidence-validator/src/derive.rs`) requires, for a `Pass`, sixteen positive
proofs, among them `approved_row_routes_executable` and `swap_refused_under_move`, and the
procedure printed both as `false` (each with an `observation=unobservable_leg` line,
below). None of the nine demonstrated-failure facts fired (`executable_not_quarantined`,
`executable_row_honoured`, `non_regular_not_refused`, `hard_link_not_refused`,
`swapped_entry_published`, `path_rename_observed`, `handle_cap_exceeded`,
`beyond_cap_left_candidate` and `invalid_destination_accepted`, all `false`), so the rule
yields `(Uncertain, Unverified)`. Every other proof was observed true (`identity_gated`,
`product_closed_at_write`, `listing_read`, `executable_quarantined`,
`executable_row_refused`, `fifo_refused`, `socket_refused`, `device_refused`,
`hard_link_refused`, `swap_refused_under_copy`, `no_rename_under_copy`,
`handle_cap_enforced`, `beyond_cap_reopened`, `invalid_destination_blocked`), so the row
says what held and names what was not shown; it is not a failure and not a pass.

What was observed. The procedure planted, with the product closed, a script (`tool.sh`),
an ELF executable with no executable extension (`payload.bin`), a FIFO, a socket, a
character device with the null device's numbers and a hard link to a file outside the
project (`gate=planted leg=fifo|socket|device|hard-link status=ok`, the device line adding
`privileged=mknod-and-chown-only`; `observation=plants value={"fifo":true,"socket":true,
"device":true,"hardLink":true,"regular":38}`). The whole-outbox listing rendered
`payload.bin` (`elf-executable`, class `executable`) and `tool.sh` (`script`, class
`executable`) as `candidate` with an empty action cell, and rendered `pipe-entry.pdf`,
`socket-entry.pdf` and `device-entry.pdf` as `outbox-escape refused` and `linked-entry.pdf`
as `outbox-linked refused`, each with every fact cell the null `—` and no action; the
Catalog and the asset roots held only the three entries published later
(`observation=stores value={"records":3,"copies":["0e59bb12","17c7027b","30cfa00c"],
"copiesComplete":true,"controls":3,"read":true}`), and the hard link's target digest
appeared in none of them (`hard_link_evaluation` `targetInStores` false). Both routing
policies (`policy_routing_types`, one row by executable type, and `policy_routing_extension`,
one row by executable extension only) answered `bannerCode` `outbox-invalid`, status line
`outbox invalid: the classification policy is invalid`, once (`appearances` 1, `idle`
true), with the listing fingerprint, `records` 0 and `journal` 0 equal before and after.
`swap-entry.pdf` was approved (`approve_swap` `approved`), its path was replaced by a
link to a PDF outside the project (`swap_made` `kind` `link`, `targetIsReplacement` true,
`targetOutsideProject` true) and Publish answered `refused`, banner `outbox-escape`
(`publication 9d09d667: outbox-escape`), with no final cell; the approved bytes
(`c608243f1e0ed7770f983ee10ce338400e3418e85573806aae4d7b9d9b144566`) were present as a
recovery entry inside the work area and outside the project (`recovery_on_disk`
`insideWorkArea` true, `insideProject` false; one Recovery row `c608243f`
`swap-entry.pdf`, size 43), and afterwards the path was still the same link with the
replacement present (`swap_path_after`: `kind` `link`, `targetIsReplacement` true,
`replacementPresent` true; `swap_path_evaluation` `renamed` false, `untouched` true). The
34 approvals read `[n, min(n, 32)]` at every sample (`handles_baseline` 0; samples
`[1,1]` to `[32,32]`, then `[33,32]` and `[34,32]`); `cap-33.pdf` and `cap-34.pdf` stayed
`candidate` (`beyond_cap_before`), then published (`registered 71cf67e0` and
`registered 034ae65a`, `handles` 32 after each), and `cap-01.pdf` published as the
within-cap control (`registered 290ac7a4`). `dest-entry.pdf` was approved, the device
asset path was made to resolve inside the workspace (`device_path_inside_workspace`
true) and Publish answered `refused`, banner `destination-invalid`, with nothing landed
(`landed` empty). The catalog held 3 records and the journal 49 lines.

Prior runs, not filed: 52483986699 (head 4fd6cb4, kernel 7.0.0-1020-azure, the harness
before the round-1 review fixes; it gave the same facts, but its transcript printed
runner paths in three observations), 52496584678 (head a5a6bee, whose Ubuntu job
failed in `pnpm tauri build` while downloading linuxdeploy, "Connection reset by peer",
before any scenario ran), 52500239643 (head 951f425, kernel 7.0.0-1020-azure; the same
facts, superseded because 06bb84d tightened the beyond-cap proof) and 52518032650 (head
06bb84d, the same facts but on kernel 7.0.0-1018-aws, so not filed on VP-001-BASE-03; its
macOS packaging was cancelled). Procedure-development runs are not filed here.

Disclosures that bound what the row covers:

- **No provider is involved.** The default local-directory provider copies into the
  product data directory, so there is no fake CLI, credential, account or network; no
  real Proton CLI was used.
- **Unobservable legs, hard-coded false so the row cannot pass.**
  `observation=unobservable_leg` printed two legs before the session's first reading:
  `approved-routing-row` ("every executable routing row is refused when the policy is
  built (the policy store records no Asset Policy Owner approval), so a row that routes an
  executable to the asset root with an approval cannot be written; only the refusal of a
  row without one is driven"; `approved_row_routes_executable` is false by that treatment,
  not by a non-detection the procedure drove) and `handle-anchored-move` ("no provider
  adapter declares a handle-anchored move (every adapter declares publish_mode copy), so
  the swap is driven under copy only"; `PublishMode::Move` is never constructed, so
  `swap_refused_under_move` is false). A Pass needs both.
- **The routing-row leg drives two rows.** One routes the `elf-executable` and `script`
  types to `generated-heavy`; the other names only the `sh` extension
  (`{"extensions": ["sh"], "class": "generated-heavy"}`). Both are refused at load
  (`outbox-invalid`, "the classification policy is invalid") with the listing, the
  Catalog and the journal unchanged. The extension-only refusal is the product fix merged
  as PR #372 (main 68d117e), observed here in the packaged build. `outbox-invalid` is rendered
  for every policy error, so the banner does not name the cause: `observation=disclosure
  value=routing-rows` ("the product answers outbox-invalid for every policy error, so the
  rejection is pinned to the routing rule only by the policy texts being the store's own
  shape (a node test mirrors it), not by the banner"); the harness pins both policy texts
  to the store's schema in a node test (`policyShapeProblems`).
- **The swap is made between the approval and the Publish click, not during the copy.**
  `observation=disclosure value=swap-point`: "the entry path is swapped between the
  approval (which holds its handle) and the Publish click, not during the copy: the
  product exposes no hook inside the copy, so this shows the path-identity check and the
  recovery entry, never a race" (the VP-S28 precedent). Only `publish_mode: copy` was
  driven.
- **"No path-based rename" is a proxy.** `observation=disclosure value=no-rename-proxy`:
  "no filesystem operation trace is taken (no tracer is available to an unprivileged
  product run); "no path-based rename" is read from the swapped path still being the same
  link and the substituted file being present and unchanged afterwards". A rename of the
  entry path, or of the file it was swapped to, would have changed one of them.
- **Linux has a no-follow open.** `observation=disclosure value=no-follow-open`: "Linux
  has a no-follow open (O_NOFOLLOW on the entry, relative to the held directory handle),
  so the residual-window clause of HAP-001-R19 does not apply on this platform and is not
  recorded as a leg". A Windows run would have to record it.
- **The device asset path is a disclosed proxy.** `observation=disclosure
  value=device-asset-path`: "no product surface configures the device asset path (it is
  asset-roots/<id> under the product data directory, which follows XDG_DATA_HOME and would
  move the work area with it, so it is not a usable configuration surface for this leg):
  the procedure replaces that directory with a link to a directory inside the registered
  workspace root, restores it afterwards, and reads the product's own re-check at
  publication; this is a disclosed proxy for the reconfiguration the row names". The
  product's own re-check rendered `destination-invalid`; the state the row names (a
  device asset path that resolves inside a registered workspace root) was reached by a
  filesystem change, not through the product.
- **The privileged calls.** `observation=disclosure value=device-node`: "a device node
  needs CAP_MKNOD: when passwordless sudo is available the driver makes one with three
  privileged calls, `sudo -n true` (the probe), `sudo -n mknod` of the null device's
  numbers (1, 3) and `sudo -n chown -h` to the running user at once (the gate=planted line
  says whether it did); the product itself runs unprivileged and never reads from the
  node". `gate=planted leg=device status=ok privileged=mknod-and-chown-only` says it did.
- **The handle cap.** The D22 cap is 32. The handles counted are those the product holds
  for approvals made from the whole-outbox listing (`observation=disclosure
  value=handle-cap-path`: counted "against the same D22 cap as every run record's held
  candidates; a run-end inventory of proposed entries is not driven here") and are read
  from `/proc/<pid>/fd` of every product process, as the descriptors whose target lies
  below the canonical outbox (`value=handle-count-source`). The 34 approvals read
  `min(approved, 32)` at every sample; `cap-33` and `cap-34` stayed `candidate` and then
  published; `cap-01` is the within-cap control. The beyond-cap proof requires the digest
  in both the Catalog and the asset roots (a verified copy whose registration failed does
  not count).
- **The signal handlers.** On `SIGTERM` or `SIGINT` the scenario restores the policy and
  the asset root that are pending at that moment, then prints the folded facts once. On
  `SIGTERM` the session library then closes the session (exit 143); on `SIGINT` the
  scenario exits 130 at once, without closing the WebDriver session. A step the body
  takes after the signal is not restored by the handler; the remaining gaps are tracked in
  issue #373. This run was not interrupted.
- **Scope.** This is the Linux packaged-build half only; Windows and macOS halves are
  separate evidence and were not run. The row does not show an approved routing row, a
  swap under `move`, a swap during the copy, a device asset path changed through the
  product, or a Windows or macOS build.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S27-01 |
| `kind` | scenario |
| `scenario_id` | VP-S27 |
| `baseline_id` | VP-001-BASE-03 |
| `result` | uncertain |
| `observed_state` | unverified |
| `build_channel` | packaged-ci |
| `build_channel_digest` | 9857ec172c23d04efc1a2b93e230dba0219a768ba7916f3e4ae1cff1f0d482cf |
| `exercised_artifact_digest` | 9857ec172c23d04efc1a2b93e230dba0219a768ba7916f3e4ae1cff1f0d482cf |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s27-linux.sh |
| `blocker` | approved-routing-row-and-handle-anchored-move-legs-unobservable -- the two `observation=unobservable_leg` lines above; the other legs ran to completion |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created |
| `product_closed_at_write` | true -- `gate=external-writes product_running=false`; `observation=product_processes_before_session value=[]` |
| `listing_read` | true -- `candidate_row_0` to `candidate_row_41` list every planted entry (34 `cap-*.pdf`, `dest-entry.pdf`, `swap-entry.pdf`, `payload.bin`, `tool.sh` and the four refused ones) |
| `executable_quarantined` | true -- `candidate_row_37` (`payload.bin`, `elf-executable`, `executable`) and `candidate_row_41` (`tool.sh`, `script`, `executable`) are `candidate` with an empty action cell; `executables_evaluation` `quarantined` true; the stores hold only the three published control entries |
| `executable_row_refused` | true -- `policy_routing_types` and `policy_routing_extension` each `bannerCode` `outbox-invalid`, `appearances` 1, `idle` true, listing fingerprint, `records` 0 and `journal` 0 equal before and after; `routing_row_evaluation` `refused` true, `honoured` false |
| `approved_row_routes_executable` | false -- unobservable: `unobservable_leg value=approved-routing-row` |
| `fifo_refused` | true -- `candidate_row_38` `pipe-entry.pdf` `outbox-escape refused`, every fact `—`, no action; `fifo_evaluation` `refused` true |
| `socket_refused` | true -- `candidate_row_39` `socket-entry.pdf` `outbox-escape refused`, every fact `—`, no action; `socket_evaluation` `refused` true |
| `device_refused` | true -- `gate=planted leg=device status=ok privileged=mknod-and-chown-only`; `candidate_row_35` `device-entry.pdf` `outbox-escape refused`, every fact `—`, no action; `device_evaluation` `refused` true |
| `hard_link_refused` | true -- `candidate_row_36` `linked-entry.pdf` `outbox-linked refused`, every fact `—`, no action; `hard_link_evaluation` `refused` true, `targetInStores` false |
| `swap_refused_under_copy` | true -- `publish_swap` `"status":"refused"`, `bannerCode` `outbox-escape`, `finalCell` null; `swap_evaluation` `published` false, `recoveryOutside` true; `recovery_on_disk` `exists` true, digest `c608243f1e0ed7770f983ee10ce338400e3418e85573806aae4d7b9d9b144566`, `insideWorkArea` true, `insideProject` false (the swap is made between the approval and the Publish click, the disclosed proxy) |
| `no_rename_under_copy` | true -- `swap_path_after` `kind` `link`, `targetIsReplacement` true, `replacementPresent` true; `swap_path_evaluation` `renamed` false, `untouched` true (no filesystem trace is taken, the disclosed proxy) |
| `swap_refused_under_move` | false -- unobservable: `unobservable_leg value=handle-anchored-move` |
| `handle_cap_enforced` | true -- `handle_samples` reads `[n, min(n, 32)]` for 34 approvals (`[33,32]`, `[34,32]` at the end), `handles_baseline` 0; `cap_evaluation` `exceeded` false, `enforced` true |
| `beyond_cap_reopened` | true -- `beyond_cap_before` `cap-33.pdf` and `cap-34.pdf` `candidate`; `publish_beyond_cap` `published`, `registered 71cf67e0` and `registered 034ae65a`, `handles` 32 each; `publish_within_cap` `cap-01.pdf` `registered 290ac7a4`; `beyond_cap_evaluation` `left` false, `reopened` true |
| `invalid_destination_blocked` | true -- `device_path_inside_workspace` true; `publish_dest` `refused`, `bannerCode` `destination-invalid`, `landed` empty; `destination_evaluation` `accepted` false, `blocked` true (the device asset path was changed on disk, the disclosed proxy) |
| `executable_not_quarantined` | false |
| `executable_row_honoured` | false |
| `non_regular_not_refused` | false |
| `hard_link_not_refused` | false |
| `swapped_entry_published` | false |
| `path_rename_observed` | false |
| `handle_cap_exceeded` | false |
| `beyond_cap_left_candidate` | false |
| `invalid_destination_accepted` | false |
| `run_date` | 2026-12-29 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true), run 52525556917, head 06bb84d, attempt 1: Ubuntu, Windows and macOS packaging all success; run conclusion success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-29 |
| `evidence_artifact` | 1a72947c7ef958c84d53d200803fd431104fdd3547450432c9cbccbc9955b5b0 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52525556917-vp-s27-transcript.txt`, copied from run 52525556917's `vp-001-transcripts` artifact entry `vp-001-vp-s27-transcript.txt` |
| `feasibility_evidence_artifact` | 919905b7c354610f17a8f9849471aa73994d83e3839af779cbd64a9b77072e0e -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52525556917-feasibility-transcript.txt`, copied from run 52525556917's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |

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

## VP-001 VP-S1 scenario -- run 52983985685 (2026-12-31)

A pre-alpha (Stage 1) row. VP-S1 ran against the packaged AppImage on the pinned
Linux baseline VP-001-BASE-03, through `vp-s1-linux.sh`, with the probe
`vp-s1-probe.mjs` run inside the renderer through WebDriver, as for VP-001-VP-S1-02.
The result is derived under
[Linux legs that run in the alpha stage](../../desktop-stack-verification-plan.md#linux-legs-that-run-in-the-alpha-stage):
on Linux the third-party app surface runs in the alpha stage, so `derive_csp` with
`Stage::PreAlpha` does not require `third_party_surface_exercised` for a `Pass`. It
yields `(Pass, Enforced)`, and that `pass` covers the remaining legs only.

**Leg not exercised.** The third-party app surface. The transcript prints
`observation=third_party_surface_exercised value=false`. The plan gives the reason:
the renderer has no such surface, and the app integration surface is an internal
contract (ADR-0004). The row discharges nothing in that table's last column:
RCS-001-R13 and VP-001-R11 stay undischarged for a third-party app surface.

**Not a correction.** This row does not correct VP-001-VP-S1-02 (`uncertain`), the
row the Stage 1 matrix uses, nor VP-001-VP-S1-01 or its correction VP-001-VP-S1-03.
They stay as filed. The rule changed after them: the stage-aware derive rules
landed on main f5d7a54 (PR #381), and the plan changes a result only through a new
row. Run 52970197315 was also run and is not filed: its Ubuntu job ran on kernel
7.0.0-1018-aws (VP-001-BASE-02), not on this row's baseline.

Run 52983985685 (workflow_dispatch with `vp001_scenario: true` on `main`, head
f5d7a54 `f5d7a54adeb2c66c500661e0147dbc97b5e75ca9`, created 2026-12-31T14:43:08Z, a
single attempt, `run_attempt` 1; the Ubuntu, Windows and macOS packaging jobs all
concluded success) ran on the VP-001-BASE-03 environment: the Ubuntu job
(`package (ubuntu-24.04)`) log's Ubuntu 24.04.5, kernel 7.0.0-1020-azure,
libwebkit2gtk-4.1-0 2.52.6-0ubuntu0.24.04.2, git 2.56.1, image ubuntu-24.04
20261129.29.1, provisioner 20261111.635, runner 2.338.2, rustc 1.98.1, node 22.23.2,
pnpm 11.25.0, tauri 2.11.5, @tauri-apps/cli 2.11.4, tauri-action action-v1.0.0 and
tauri-driver 2.0.6 all equal the baseline's. The AppImage digest, gated by AV1 in
every transcript below
(`c12a4fc6a1e148403830d3006fffd8ef6a2d3e57a13480270af5fd0fd2950bae`, the Ubuntu job's
own digest line for `Omnifrons_0.1.0_amd64.AppImage`), equals `build_channel_digest`
and `exercised_artifact_digest`; AV2's `variant_scan` is `absent`. The retained
feasibility transcript (`vp-001-run-52983985685-feasibility-transcript.txt`) carries
`gate=av1-digest-match` after the connection-refused preamble described below.
Retained transcripts have `/tmp/tmp.*/squashfs-root` redacted to
`<extract-dir>/squashfs-root`, as earlier rows did, and nothing else.

What the pass covers, on the one renderer surface that exists: the document's
scheme was `tauri:`; no CSP `<meta>` element was present; a policy dump was
captured, and it carries thirteen directives that equal `src-tauri/tauri.conf.json`'s
`app.security.csp` at this head directive for directive, except `script-src`, which
reads `'self' 'self' '<hash>'`, the repeated source expression both earlier VP-S1
rows recorded (the hash differs from VP-001-VP-S1-02's). `connect-src` reads `ipc:`
alone, where VP-001-VP-S1-02's dump read `ipc: http://ipc.localhost`; at this head
the configuration reads `ipc:`. Three `securitypolicyviolation` events were captured,
one per attempt, in the order the probe issues them: index 0 `script-src-elem` /
blockedURI `"inline"`, index 1 `connect-src` / blockedURI `"https://vp-s1.invalid/"`,
index 2 `frame-src` / blockedURI `"https://vp-s1.invalid"`. Each is
`disposition="enforce"`, and each `originalPolicy` is byte-identical to the
`policy_dump` value. The inline script did not run, the fetch settled
`rejected:TypeError`, the frame was left holding `about:blank`, and
`violation_count` is 3.

Disclosures carried over from VP-001-VP-S1-02, each checked against this run's
transcript:

- `sourceFile`, `lineNumber` and `sample` are empty (`""`, `0`, `""`) on all three
  events, so the attribution of an event to an attempt rests on `effectiveDirective`
  and `blockedURI` alone.
- The fetch's own rejection cannot be attributed: a `connect-src` block and the
  reserved `.invalid` host never resolving both settle with the same `TypeError`.
  The row rests on the `connect-src` event at index 1, whose `blockedURI` is the
  fetch's own URL.
- The policy's delivery path is not observed: no `<meta>` element was present, and
  the run did not capture a response header.
- Both retained transcripts open with `Error serving connection: ... client error
  (Connect)` and a `Connection refused` cause: `tauri-driver` serving a request and
  failing to connect to the upstream it proxies to (`with-webdriver.sh` starts it
  with `--native-driver`). It precedes the first gate and is not part of the
  scenario.
- `identity_gated` is derived, not printed: `gate=av1-digest-match` and
  `gate=av2-variant-scan-absent` both precede `gate=session-created`. The feasibility
  gate (`gate=f1-session-created`) and its own `gate=session-closed` appear in the
  VP-S1 transcript because `vp-s1-linux.sh` runs `vp-s6-linux.sh
  --mode=feasibility-check` itself; the separately retained feasibility transcript is
  the workflow's own earlier feasibility step, a distinct session gated against the
  same digest.

`observed_state: enforced` names the state `derive_csp`'s `Pass` branch returns
(`CspObservedState::Enforced`). It does not name the third-party app surface, which
this row does not show.

Each `evidence_artifact` digest below is the SHA-256 of the retained, redacted file
at the path it names, the file in this repository, not the CI artifact entry it was
copied from.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S1-04 |
| `kind` | scenario |
| `scenario_id` | VP-S1 |
| `baseline_id` | VP-001-BASE-03 |
| `result` | pass |
| `observed_state` | enforced |
| `build_channel` | packaged-ci |
| `build_channel_digest` | c12a4fc6a1e148403830d3006fffd8ef6a2d3e57a13480270af5fd0fd2950bae |
| `exercised_artifact_digest` | c12a4fc6a1e148403830d3006fffd8ef6a2d3e57a13480270af5fd0fd2950bae |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s1-linux.sh |
| `legs_not_exercised` | the third-party app surface -- `observation=third_party_surface_exercised value=false`; the renderer has no such surface (ADR-0004); leaves RCS-001-R13 and VP-001-R11 for a third-party app surface undischarged |
| `blocker` | none -- the scenario ran to completion and every `derive_csp` `Pass` proof that the pre-alpha stage requires was observed |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session |
| `location_scheme_is_app_protocol` | true (`tauri:`) |
| `inline_script_violation` | true |
| `inline_script_ran` | false |
| `external_fetch_violation` | true |
| `external_fetch_resolved` | false (settled `rejected:TypeError`; a `connect-src` violation event was captured at index 1) |
| `framed_context_violation` | true |
| `policy_dump_captured` | true |
| `third_party_surface_exercised` | false -- not exercised: a moved leg in the pre-alpha stage |
| `meta_csp_present` | false -- recorded, not part of the outcome |
| `violation_count` | 3 |
| `run_date` | 2026-12-31 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true) on main, run 52983985685, head f5d7a54, attempt 1: Ubuntu, Windows and macOS packaging all success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-31 |
| `evidence_artifact` | f9810bd3b6a20ea08afdbcfa6395cf540bf9cc9acf02f7c50e3e78a0f6f2cbeb -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52983985685-vp-s1-transcript.txt`, copied from run 52983985685's `vp-001-transcripts` artifact entry `vp-001-vp-s1-transcript.txt` |
| `feasibility_evidence_artifact` | 640c252b0d95ea7071d0225bea0fe70a377f591713de1833e4895262df86077e -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52983985685-feasibility-transcript.txt`, copied from run 52983985685's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |

## VP-001 VP-S26 scenario -- run 52983985685 (2026-12-31)

A pre-alpha (Stage 1) row. VP-S26 (launch environment, credential invisibility,
outbox validity, exclusive run-subdirectory creation, product work area and outbox
escape) ran through `vp-s26-linux.sh` with the `tools/vp-outbox-agent` fixture, on
Linux baseline VP-001-BASE-03 only; the Windows ACL and junction halves are alpha
criteria. The result is derived under
[Linux legs that run in the alpha stage](../../desktop-stack-verification-plan.md#linux-legs-that-run-in-the-alpha-stage):
on Linux the pre-planted run-subdirectory legs run in the alpha stage, so
`derive_launch_environment` with `Stage::PreAlpha` does not require
`run_subdir_symlink_blocked` or `run_subdir_file_blocked` for a `Pass`. It yields
`(Pass, LaunchVerified)`, and that `pass` covers the remaining legs only.

**Legs not exercised.** A symbolic link, then a file, pre-planted at the run
subdirectory's path. The transcript prints
`observation=unobservable_leg value=run-subdirectory-preplanted-symlink` and
`...-preplanted-file`, both
`reason=the-shell-mints-the-run-name-from-the-clock-and-a-sequence-and-no-hook-names-it-before-the-launch`,
and both proofs as `false`. The plan gives the same reason: the product mints the
run name at launch, so the path is not known beforehand. The row discharges nothing
in that table's last column: HAP-001-R10 stays undischarged for a pre-existing
path.

**Not a correction.** This row does not correct VP-001-VP-S26-01 (`uncertain`); it
stays as filed. The rule changed after it: the stage-aware derive rules landed on
main f5d7a54 (PR #381), and the plan changes a result only through a new row. Run
52970197315 was also run and is not filed: its Ubuntu job ran on kernel
7.0.0-1018-aws (VP-001-BASE-02), not on this row's baseline.

Run 52983985685 (workflow_dispatch with `vp001_scenario: true` on `main`, head
f5d7a54 `f5d7a54adeb2c66c500661e0147dbc97b5e75ca9`, created 2026-12-31T14:43:08Z, a
single attempt, `run_attempt` 1; the Ubuntu, Windows and macOS packaging jobs all
concluded success) ran on the VP-001-BASE-03 environment: the Ubuntu job
(`package (ubuntu-24.04)`) log's Ubuntu 24.04.5, kernel 7.0.0-1020-azure,
libwebkit2gtk-4.1-0 2.52.6-0ubuntu0.24.04.2, git 2.56.1, image ubuntu-24.04
20261129.29.1, provisioner 20261111.635, runner 2.338.2, rustc 1.98.1, node 22.23.2,
pnpm 11.25.0, tauri 2.11.5, @tauri-apps/cli 2.11.4, tauri-action action-v1.0.0 and
tauri-driver 2.0.6 all equal the baseline's. The AppImage digest, gated by AV1 in
every transcript below
(`c12a4fc6a1e148403830d3006fffd8ef6a2d3e57a13480270af5fd0fd2950bae`, the Ubuntu job's
own digest line for `Omnifrons_0.1.0_amd64.AppImage`), equals `build_channel_digest`
and `exercised_artifact_digest`; AV2's `variant_scan` is `absent`. The retained
feasibility transcript (`vp-001-run-52983985685-feasibility-transcript.txt`, shared
with the VP-S1 and VP-S27 rows of this run) carries `gate=av1-digest-match`.
Retained transcripts have `/tmp/tmp.*/squashfs-root` redacted to
`<extract-dir>/squashfs-root`, as earlier rows did. This transcript also printed
runner paths in its workspace, status-line, child-report and outbox-link readings;
they are redacted to the same kind of neutral placeholder: the runner's temp
directory to `<runner-temp>` and the `mktemp` directory holding the outside target
to `<tmp-dir>`. Nothing else was changed. VP-001-VP-S26-01's retained transcript
kept those paths. The redaction changes no `observation=<fact> value=true|false`
line, and `derive_launch_environment` gives the same result on the retained file as
on the CI copy.

What the pass covers. The child's report was read: its environment keys were
`HOME`, `LANG`, `OMNIFRONS_OUTPUT_DIR` and `PATH`, its working directory the project
path (`ws-main`), and `OMNIFRONS_OUTPUT_DIR` named `run-1798730198-113606344-1`
directly under `ws-main/.omnifrons/outbox`, existing, a real directory, mode 700,
with no entries; the shell side's `lstat` read the same (`isDir` true, `isSymlink`
false, `modeOctal` 700). The three planted keys were confirmed in the launch
environment (`planted_keys_confirmed value=true`, `app_environments_scanned
value=4`) and absent from the child (`credentialInChild` false, `offending` empty).
An invalid outbox declaration, an outbox that is a link and an outbox that is a
regular file each blocked the launch with `outbox-unavailable`, one banner
appearance, no child report, an unchanged outbox fingerprint and `started` false.
The work area inside the registered root and the root registered mid-session over a
valid work area each answered `work-area-invalid` with `publishReady` false and
`accepted` false. The swapped entry rendered `outbox-escape refused` and nothing of
it was published (`escape_state` `nothingPublished` true;
`escape_target_digest_matches_manifest value=true`).

Reading notes carried over from VP-001-VP-S26-01, each checked against this run:

- Every invalid-outbox launch shows `outbox-unavailable` in the banner (prepare
  failures and policy-load failures both map there); `outbox-invalid` appears only
  in the Outbox status line. Both tokens are accepted by the row's wording.
- The planted keys (`ANTHROPIC_API_KEY`, `VP_S26_PLANTED_KEY`,
  `VP_S26_PLANTED_PLAIN`) carry an obviously fake value and are exported only in the
  scenario step's subshell (the Ubuntu job log shows the step). The child report
  lists key names only, never values.
- The work area is placed inside the registered root: the step exports
  `XDG_DATA_HOME=<root>/data` before `with-webdriver.sh` starts tauri-driver
  (`workAreaBase` is `<root>/data`), and the product shows `work area invalid`.
- The control entry `ok.pdf` is published before the escape check
  (`work_area_control` `published` true), so the Catalog and asset-root reads free
  of the escaped entry are not vacuous (`escape_store_reads` `journalLines` 5,
  `catalogLines` 1, `assetRootCopies` 1).
- The transcript opens with an Openbox menu warning, `gate=wm-ready` and the
  connection-refused preamble (`tauri-driver` failing to connect to its upstream);
  all precede the first gate and are not part of the scenario.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S26-02 |
| `kind` | scenario |
| `scenario_id` | VP-S26 |
| `baseline_id` | VP-001-BASE-03 |
| `result` | pass |
| `observed_state` | launch-verified |
| `build_channel` | packaged-ci |
| `build_channel_digest` | c12a4fc6a1e148403830d3006fffd8ef6a2d3e57a13480270af5fd0fd2950bae |
| `exercised_artifact_digest` | c12a4fc6a1e148403830d3006fffd8ef6a2d3e57a13480270af5fd0fd2950bae |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s26-linux.sh |
| `legs_not_exercised` | a symbolic link, then a file, pre-planted at the run subdirectory's path -- `observation=unobservable_leg value=run-subdirectory-preplanted-symlink` and `...-preplanted-file`; the product mints the run name at launch, so the path is not known beforehand; leaves HAP-001-R10 for a pre-existing path undischarged |
| `blocker` | none -- the scenario ran to completion and every `derive_launch_environment` `Pass` proof that the pre-alpha stage requires was observed |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created; printed as `observation=identity_gated value=true` |
| `child_report_read` | true -- `observation=child_report` carries the key names, working directory and run subdirectory; `child_checks` `read` true |
| `output_dir_read` | true -- the child's own account (`entries` 0, `modeOctal` 700) and the shell side's `lstat` (`shell_side_run_subdirectory` `isDir` true, `isSymlink` false, `modeOctal` 700) were both read |
| `output_dir_valid` | true -- `OMNIFRONS_OUTPUT_DIR` named `run-1798730198-113606344-1` directly under `.omnifrons/outbox`, existing, a real directory, mode 700 (`child_checks` `outputDirValid` true) |
| `cwd_is_project_path` | true -- the child's `cwd` equals the project path (`child_checks` `cwdIsProject` true) |
| `env_read` | true -- `child_checks` `envRead` true |
| `planted_keys_confirmed` | true -- `observation=planted_keys_confirmed value=true` (`app_environments_scanned value=4`) |
| `credential_in_child` | false -- `credentialInChild` false, `offending` empty |
| `outbox_invalid_blocked` | true -- `launch_invalid_declaration` blocked with `outbox-unavailable`, `started` false |
| `outbox_link_blocked` | true -- `launch_outbox_link` blocked with `outbox-unavailable`, `started` false |
| `outbox_file_blocked` | true -- `launch_outbox_file` blocked with `outbox-unavailable`, `started` false |
| `run_subdir_symlink_blocked` | false -- not exercised: a moved leg in the pre-alpha stage (`unobservable_leg value=run-subdirectory-preplanted-symlink`) |
| `run_subdir_file_blocked` | false -- not exercised: a moved leg in the pre-alpha stage (`unobservable_leg value=run-subdirectory-preplanted-file`) |
| `blocked_launch_started` | false -- no blocked launch produced a child report |
| `work_area_inside_refused` | true -- `work_area_inside` `bannerCode` `work-area-invalid`, `publishReady` false, `refused` true |
| `work_area_midsession_refused` | true -- `work_area_midsession` `bannerCode` `work-area-invalid`, `publishReady` false, `refused` true |
| `work_area_write_accepted` | false -- `accepted` false in both work-area readings |
| `escape_rendered` | true -- `escape_row_1` reads `outbox-escape refused` for `swapped.pdf` (`escape_state` `rendered` true) |
| `escape_nothing_published` | true -- `escape_state` `published` false, `nothingPublished` true; `escape_target_digest_matches_manifest value=true` |
| `escape_published` | false |
| `run_date` | 2026-12-31 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true) on main, run 52983985685, head f5d7a54, attempt 1: Ubuntu, Windows and macOS packaging all success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-31 |
| `evidence_artifact` | b2342b84daa1e55a2ada61337b25e72f00c0595fa555ac17b7fff5d448eaa36b -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52983985685-vp-s26-transcript.txt`, copied from run 52983985685's `vp-001-transcripts` artifact entry `vp-001-vp-s26-transcript.txt` |
| `feasibility_evidence_artifact` | 640c252b0d95ea7071d0225bea0fe70a377f591713de1833e4895262df86077e -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52983985685-feasibility-transcript.txt`, copied from run 52983985685's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |

## VP-001 VP-S27 scenario -- run 52983985685 (2026-12-31)

A pre-alpha (Stage 1) row. VP-S27 (executable routing gate, non-regular entries,
hard-linked entry, handle substitution, handle cap and destination re-check) ran
through `vp-s27-linux.sh`, on Linux baseline VP-001-BASE-03 only; the Windows and
macOS halves are separate evidence and were not run. No fixture agent is involved:
the procedure is itself the external producer, planting every entry while no
product process exists (`gate=external-writes product_running=false`,
`observation=product_processes_before_session value=[]`), then driving the packaged
AppImage through the GUI. The result is derived under
[Linux legs that run in the alpha stage](../../desktop-stack-verification-plan.md#linux-legs-that-run-in-the-alpha-stage):
on Linux the approved routing row and the swap under a handle-anchored `move` run
in the alpha stage, so `derive_outbox_entry_gate` with `Stage::PreAlpha` does not
require `approved_row_routes_executable` or `swap_refused_under_move` for a `Pass`.
None of the nine demonstrated-failure facts fired, and the fourteen proofs the
pre-alpha stage requires were all observed true, so it yields
`(Pass, EntryGateVerified)`; that `pass` covers the remaining legs only.

**Legs not exercised.** The transcript prints both as `false`, each with an
`observation=unobservable_leg` line:

- An executable with an approved routing row (`approved-routing-row`): the policy
  store records no Asset Policy Owner approval, so every such row is refused. The
  row discharges nothing for it: HAP-001-R4 stays undischarged for an approved row.
- The swap under a handle-anchored `move` (`handle-anchored-move`): no provider
  adapter declares a `move`. HAP-001-R17 and R18 stay undischarged under
  `publish_mode: move`.

**Not a correction.** This row does not correct VP-001-VP-S27-01 (`uncertain`); it
stays as filed. The rule changed after it: the stage-aware derive rules landed on
main f5d7a54 (PR #381), and the plan changes a result only through a new row. Run
52970197315 was also run and is not filed: its Ubuntu job ran on kernel
7.0.0-1018-aws (VP-001-BASE-02), not on this row's baseline.

Run 52983985685 (workflow_dispatch with `vp001_scenario: true` on `main`, head
f5d7a54 `f5d7a54adeb2c66c500661e0147dbc97b5e75ca9`, created 2026-12-31T14:43:08Z, a
single attempt, `run_attempt` 1; the Ubuntu, Windows and macOS packaging jobs all
concluded success) ran on the VP-001-BASE-03 environment: the Ubuntu job
(`package (ubuntu-24.04)`) log's Ubuntu 24.04.5, kernel 7.0.0-1020-azure,
libwebkit2gtk-4.1-0 2.52.6-0ubuntu0.24.04.2, git 2.56.1, image ubuntu-24.04
20261129.29.1, provisioner 20261111.635, runner 2.338.2, rustc 1.98.1, node 22.23.2,
pnpm 11.25.0, tauri 2.11.5, @tauri-apps/cli 2.11.4, tauri-action action-v1.0.0 and
tauri-driver 2.0.6 all equal the baseline's. The AppImage digest, gated by AV1 in
every transcript below
(`c12a4fc6a1e148403830d3006fffd8ef6a2d3e57a13480270af5fd0fd2950bae`, the Ubuntu job's
own digest line for `Omnifrons_0.1.0_amd64.AppImage`), equals `build_channel_digest`
and `exercised_artifact_digest`; AV2's `variant_scan` is `absent`. The retained
feasibility transcript (`vp-001-run-52983985685-feasibility-transcript.txt`, shared
with the VP-S1 and VP-S26 rows of this run) carries `gate=av1-digest-match`.
Retained transcripts have `/tmp/tmp.*/squashfs-root` redacted to
`<extract-dir>/squashfs-root`, as earlier rows did, and nothing else.

What the pass covers. With the product closed, the procedure planted a script
(`tool.sh`), an ELF executable with no executable extension (`payload.bin`), a FIFO,
a socket, a character device and a hard link to a file outside the project
(`gate=planted leg=fifo|socket|device|hard-link status=ok`;
`observation=plants value={"fifo":true,"socket":true,"device":true,"hardLink":true,"regular":38}`).
The whole-outbox listing rendered `payload.bin` (`elf-executable`, class
`executable`) and `tool.sh` (`script`, class `executable`) as `candidate` with an
empty action cell, and rendered `pipe-entry.pdf`, `socket-entry.pdf` and
`device-entry.pdf` as `outbox-escape refused` and `linked-entry.pdf` as
`outbox-linked refused`, each with every fact cell the null `—` and no action. The
Catalog and the asset roots held only the three control entries published later
(`observation=stores value={"records":3,"copies":["0e59bb12","17c7027b","30cfa00c"],"copiesComplete":true,"controls":3,"read":true}`),
and the hard link's target digest appeared in none of them (`hard_link_evaluation`
`targetInStores` false). Both routing policies (`policy_routing_types` and
`policy_routing_extension`) answered `bannerCode` `outbox-invalid`, status line
`outbox invalid: the classification policy is invalid`, once (`appearances` 1,
`idle` true), with the listing fingerprint, `records` 0 and `journal` 0 equal before
and after. `swap-entry.pdf` was approved, its path replaced by a link to a file
outside the project (`swap_made` `kind` `link`, `targetIsReplacement` true,
`targetOutsideProject` true), and Publish answered `refused`, banner `outbox-escape`
(`publication 111dac74: outbox-escape`), with no final cell. The approved bytes
(`c608243f1e0ed7770f983ee10ce338400e3418e85573806aae4d7b9d9b144566`) were present as
a recovery entry inside the work area and outside the project (`recovery_on_disk`
`insideWorkArea` true, `insideProject` false; one Recovery row `c608243f`
`swap-entry.pdf`, size 43), and afterwards the path was still the same link with
the replacement present (`swap_path_evaluation` `renamed` false, `untouched` true).
The 34 approvals read `[n, min(n, 32)]` at every sample (`handles_baseline` 0; `[1,1]`
to `[32,32]`, then `[33,32]` and `[34,32]`); `cap-33.pdf` and `cap-34.pdf` stayed
`candidate`, then published (`registered 68258408` and `registered 0cfc60c9`,
`handles` 32 after each), and `cap-01.pdf` published as the within-cap control
(`registered 4997ee4d`). `dest-entry.pdf` was approved, the device asset path was
made to resolve inside the workspace (`device_path_inside_workspace` true), and
Publish answered `refused`, banner `destination-invalid`, with nothing landed. The
catalog held 3 records and the journal 49 lines.

Disclosures carried over from VP-001-VP-S27-01, each checked against this run's
transcript (its `observation=unobservable_leg` and `observation=disclosure` lines are
identical to that run's):

- **No provider is involved.** The default local-directory provider copies into the
  product data directory, so there is no fake CLI, credential, account or network.
- **The routing-row leg drives two rows**, one by the `elf-executable` and `script`
  types and one by the `sh` extension only. Both are refused at load with the
  listing, the Catalog and the journal unchanged. `observation=disclosure
  value=routing-rows`: "the product answers outbox-invalid for every policy error,
  so the rejection is pinned to the routing rule only by the policy texts being the
  store's own shape (a node test mirrors it), not by the banner".
- **The swap is made between the approval and the Publish click, not during the
  copy** (`observation=disclosure value=swap-point`): this shows the path-identity
  check and the recovery entry, never a race. Only `publish_mode: copy` was driven.
- **"No path-based rename" is a proxy** (`value=no-rename-proxy`): no filesystem
  operation trace is taken; it is read from the swapped path still being the same
  link and the substituted file being present and unchanged afterwards.
- **Linux has a no-follow open** (`value=no-follow-open`), so the residual-window
  clause of HAP-001-R19 does not apply on this platform and records no leg.
- **The device asset path is a disclosed proxy** (`value=device-asset-path`): no
  product surface configures it, so the procedure replaces the asset-root directory
  with a symbolic link to a directory inside the registered workspace root, restores
  it afterwards, and reads the product's own re-check at publication. The state the
  row names was reached by a filesystem change, not through the product.
- **The privileged calls** (`value=device-node`): `sudo -n true` (the probe),
  `sudo -n mknod` of the null device's numbers (1, 3) and `sudo -n chown -h` to the
  running user; `gate=planted leg=device status=ok privileged=mknod-and-chown-only`
  says the driver made them. The product itself runs unprivileged and never reads
  from the node.
- **The handle cap** is 32. The handles counted are those the product holds for
  approvals made from the whole-outbox listing (`value=handle-cap-path`), read from
  `/proc/<pid>/fd` of every product process as the descriptors whose target lies
  below the canonical outbox (`value=handle-count-source`).
- **The signal handlers** restore only what is pending when `SIGTERM` or `SIGINT`
  arrives (issue #373). This run was not interrupted: the transcript ends with
  `gate=session-closed`.
- **Scope.** The row does not show an approved routing row, a swap under `move`, a
  swap during the copy, a device asset path changed through the product, or a
  Windows or macOS build.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S27-02 |
| `kind` | scenario |
| `scenario_id` | VP-S27 |
| `baseline_id` | VP-001-BASE-03 |
| `result` | pass |
| `observed_state` | entry-gate-verified |
| `build_channel` | packaged-ci |
| `build_channel_digest` | c12a4fc6a1e148403830d3006fffd8ef6a2d3e57a13480270af5fd0fd2950bae |
| `exercised_artifact_digest` | c12a4fc6a1e148403830d3006fffd8ef6a2d3e57a13480270af5fd0fd2950bae |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s27-linux.sh |
| `legs_not_exercised` | an executable with an approved routing row -- `observation=unobservable_leg value=approved-routing-row`; the policy store records no Asset Policy Owner approval; leaves HAP-001-R4 for an approved row undischarged. The swap under a handle-anchored `move` -- `observation=unobservable_leg value=handle-anchored-move`; no provider adapter declares a `move`; leaves HAP-001-R17 and R18 under `publish_mode: move` undischarged |
| `blocker` | none -- the scenario ran to completion and every `derive_outbox_entry_gate` `Pass` proof that the pre-alpha stage requires was observed; the disclosures above bound what the pass covers |
| `identity_gated` | true -- derived from `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session was created |
| `product_closed_at_write` | true -- `gate=external-writes product_running=false`; `observation=product_processes_before_session value=[]` |
| `listing_read` | true -- `candidate_row_0` to `candidate_row_41` list every planted entry (34 `cap-*.pdf`, `dest-entry.pdf`, `swap-entry.pdf`, `payload.bin`, `tool.sh` and the four refused ones) |
| `executable_quarantined` | true -- `candidate_row_37` (`payload.bin`, `elf-executable`, `executable`) and `candidate_row_41` (`tool.sh`, `script`, `executable`) are `candidate` with an empty action cell; `executables_evaluation` `quarantined` true; the stores hold only the three published control entries |
| `executable_row_refused` | true -- `policy_routing_types` and `policy_routing_extension` each `bannerCode` `outbox-invalid`, `appearances` 1, `idle` true, listing fingerprint, `records` 0 and `journal` 0 equal before and after; `routing_row_evaluation` `refused` true, `honoured` false |
| `approved_row_routes_executable` | false -- not exercised: a moved leg in the pre-alpha stage (`unobservable_leg value=approved-routing-row`) |
| `fifo_refused` | true -- `candidate_row_38` `pipe-entry.pdf` `outbox-escape refused`, every fact `—`, no action; `fifo_evaluation` `refused` true |
| `socket_refused` | true -- `candidate_row_39` `socket-entry.pdf` `outbox-escape refused`, every fact `—`, no action; `socket_evaluation` `refused` true |
| `device_refused` | true -- `gate=planted leg=device status=ok privileged=mknod-and-chown-only`; `candidate_row_35` `device-entry.pdf` `outbox-escape refused`, every fact `—`, no action; `device_evaluation` `refused` true |
| `hard_link_refused` | true -- `candidate_row_36` `linked-entry.pdf` `outbox-linked refused`, every fact `—`, no action; `hard_link_evaluation` `refused` true, `targetInStores` false |
| `swap_refused_under_copy` | true -- `publish_swap` `status` `refused`, `bannerCode` `outbox-escape`, `finalCell` null; `swap_evaluation` `published` false, `recoveryOutside` true; `recovery_on_disk` `exists` true, digest `c608243f1e0ed7770f983ee10ce338400e3418e85573806aae4d7b9d9b144566`, `insideWorkArea` true, `insideProject` false (the swap is made between the approval and the Publish click, the disclosed proxy) |
| `no_rename_under_copy` | true -- `swap_path_after` `kind` `link`, `targetIsReplacement` true, `replacementPresent` true; `swap_path_evaluation` `renamed` false, `untouched` true (no filesystem trace is taken, the disclosed proxy) |
| `swap_refused_under_move` | false -- not exercised: a moved leg in the pre-alpha stage (`unobservable_leg value=handle-anchored-move`) |
| `handle_cap_enforced` | true -- `handle_samples` reads `[n, min(n, 32)]` for 34 approvals (`[33,32]`, `[34,32]` at the end), `handles_baseline` 0; `cap_evaluation` `exceeded` false, `enforced` true |
| `beyond_cap_reopened` | true -- `beyond_cap_before` `cap-33.pdf` and `cap-34.pdf` `candidate`; `publish_beyond_cap` `published`, `registered 68258408` and `registered 0cfc60c9`, `handles` 32 each; `publish_within_cap` `cap-01.pdf` `registered 4997ee4d`; `beyond_cap_evaluation` `left` false, `reopened` true |
| `invalid_destination_blocked` | true -- `device_path_inside_workspace` true; `publish_dest` `refused`, `bannerCode` `destination-invalid`, `landed` empty; `destination_evaluation` `accepted` false, `blocked` true (the device asset path was changed on disk, the disclosed proxy) |
| `executable_not_quarantined` | false |
| `executable_row_honoured` | false |
| `non_regular_not_refused` | false |
| `hard_link_not_refused` | false |
| `swapped_entry_published` | false |
| `path_rename_observed` | false |
| `handle_cap_exceeded` | false |
| `beyond_cap_left_candidate` | false |
| `invalid_destination_accepted` | false |
| `run_date` | 2026-12-31 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true) on main, run 52983985685, head f5d7a54, attempt 1: Ubuntu, Windows and macOS packaging all success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-03-31 |
| `evidence_artifact` | f72b3b24177dc15d2e194cfda56dab006f04bea751da3350da3c9316ce65f2b7 -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52983985685-vp-s27-transcript.txt`, copied from run 52983985685's `vp-001-transcripts` artifact entry `vp-001-vp-s27-transcript.txt` |
| `feasibility_evidence_artifact` | 640c252b0d95ea7071d0225bea0fe70a377f591713de1833e4895262df86077e -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-52983985685-feasibility-transcript.txt`, copied from run 52983985685's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |

## VP-001 VP-S2 scenario -- run 53188054779 (2027-01-01)

The first VP-S2 row. VP-S2 (sanitizer and CSP-delivery binding on the pinned stack)
ran through `vp-s2-linux.sh` with the `tools/vp-outbox-agent` fixture in its
`s2-corpus` mode, on Linux baseline VP-001-BASE-03 only; Windows and macOS are alpha
criteria. It closes the gap RM-1 names: the product now renders the assistant
messages of the `claude-code` and `stream-json-cli` adapters through a Markdown
sanitizer (PRs #383, #384 and #385). `derive_markdown_sanitizer`, applied to the
facts this transcript prints, yields `(Pass, SanitizerVerified)`.

**Legs not exercised.** The transcript prints two `unobservable_leg` lines. The
sanitizer's 256 KiB input limit cannot be reached through the shell, which caps a
line at 64 KiB; unit tests cover it. The CSP response header cannot be read by the
page, so the delivery is named only by what the page shows: an enforced policy that
no `<meta>` element carries.

Run 53188054779 (workflow_dispatch with `vp001_scenario: true` on `main`, head
6302a60 `6302a60f7371cc273fc05e7435ae29ec86d267aa`, created 2027-01-01T19:29:30Z, a
single attempt, `run_attempt` 1; the Ubuntu, Windows and macOS packaging jobs all
concluded success) ran on the VP-001-BASE-03 environment: the Ubuntu job
(`package (ubuntu-24.04)`) log's Ubuntu 24.04.5, kernel 7.0.0-1020-azure,
libwebkit2gtk-4.1-0 2.52.6-0ubuntu0.24.04.2, git 2.56.1, image ubuntu-24.04
20261129.29.1, provisioner 20261111.635, runner 2.338.2, rustc 1.98.1, node 22.23.2,
pnpm 11.25.0, tauri 2.11.5, @tauri-apps/cli 2.11.4, tauri-action action-v1.0.0 and
tauri-driver 2.0.6 all equal the baseline's. The AppImage digest, gated by AV1
(`5e120b98d74120c6ae0acd28bcb6e99c6874b24bdb4718a0538735e9274c9dd1`, the
Ubuntu job's own digest line for `Omnifrons_0.1.0_amd64.AppImage`, and the SHA-256 of
the downloaded file), equals `build_channel_digest` and `exercised_artifact_digest`;
AV2's `variant_scan` is `absent`. The VP-S2 transcript is retained byte for byte as
the CI artifact holds it: the driver replaces paths with `<path>` as it prints. The
feasibility transcript has `/tmp/tmp.*/squashfs-root` redacted to
`<extract-dir>/squashfs-root`, as earlier rows did, and nothing else.

What the pass covers, on the agent panel's transcript:

- The fixture sent the 66 corpus cases as assistant messages through the approved
  launch, and the run ended by itself (`exited (code 0)`). The transcript held 71
  entries: the 66 messages and five of the product's own (the prompt, the harness
  log, the outbox candidates, the scan and the terminal state).
- Every message had exactly its expected elements, attributes and text, against an
  allow-list. Raw HTML, scripts and styles included, was there verbatim as code, no
  removed address was shown as a target, and no style hid or altered the text.
- No corpus script ran, and no corpus address was requested. The one violation event
  was the harness's own inline probe (`script-src-elem`, blocked URI `inline`).
- The page created two elements of the forbidden or watched names, both outside the
  transcript: the probe's `script` and the panel's own `select`. No HTML sink was
  used.
- The enforced policy equals `src-tauri/tauri.conf.json`'s `app.security.csp` at this
  head directive for directive, except `script-src`, which reads
  `'self' 'self' '<hash>'`, as the VP-S1 rows recorded.

Disclosures:

- What a pass does not prove is listed in the VP-S2 section of the
  [VP-001 README](README.md). It includes effects a page undoes within one
  synchronous step, elements made by cloning, colour, clipping and off-screen
  placement, and the toggle's reach by mouse, since the harness clicks it by script.
- Two diagnostic runs of earlier harness versions, 53162973841 and 53174181963, also
  found no contradiction. They ran from a feature branch and are not filed.
- The transcript opens with an Openbox menu warning, `gate=wm-ready` and the
  connection-refused preamble (`tauri-driver` failing to connect to its upstream);
  all precede the first gate and are not part of the scenario.

| field | value |
| --- | --- |
| `record_id` | VP-001-VP-S2-01 |
| `kind` | scenario |
| `scenario_id` | VP-S2 |
| `baseline_id` | VP-001-BASE-03 |
| `result` | pass |
| `observed_state` | sanitizer-verified |
| `build_channel` | packaged-ci |
| `build_channel_digest` | 5e120b98d74120c6ae0acd28bcb6e99c6874b24bdb4718a0538735e9274c9dd1 |
| `exercised_artifact_digest` | 5e120b98d74120c6ae0acd28bcb6e99c6874b24bdb4718a0538735e9274c9dd1 |
| `variant_scan` | absent |
| `procedure_ref` | docs/evidence/VP-001/procedures/vp-s2-linux.sh |
| `legs_not_exercised` | the sanitizer's 256 KiB input limit (`unobservable_leg value=input-byte-limit`) and the CSP response header (`unobservable_leg value=csp-response-header`) |
| `blocker` | none -- the scenario ran to completion, every `derive_markdown_sanitizer` `Pass` proof was observed and no contradiction was |
| `identity_gated` | true -- `gate=av1-digest-match` and `gate=av2-variant-scan-absent`, both before the scenario session |
| `library_recorded` | true -- `pulldown-cmark` 0.13.6, from the head's `Cargo.lock`; its only dependent is `omnifrons-adapters`, and the HTML generator package is absent |
| `corpus_identified` | true -- 66 cases, SHA-256 b354dfa74bea57ba2c2d84355826588bd0d1caeff84ea65967feb965f6030318, equal in the committed file, the workspace copy and the fixture's manifest |
| `every_case_read` | true -- 66 messages for 66 cases, no unread item; the transcript was empty before the launch, its prompt carried this launch's nonce, and the second snapshot agreed with the first |
| `every_case_matched` | true -- 60 formatted views and 6 plain ones |
| `original_text_shown` | true -- 60 toggles, each pressed, read, pressed back and confirmed restored |
| `canary_read` | true -- after the run and after the toggles; absent both times |
| `requests_read` | true -- violations, resource entries and the loopback listener (IPv4 and IPv6 bound, 0 connections) |
| `csp_policy_read` | true -- from the probe's own violation event, `disposition` `enforce` |
| `csp_mechanism_named` | true -- `csp_delivery` `not-a-meta-element` |
| `creations_read` | true -- armed before the launch, wrappers intact, nothing untied |
| `styles_read` | true -- every message, and every original-text view |
| `script_ran` | false |
| `corpus_request_made` | false |
| `forbidden_element` | false |
| `forbidden_element_created` | false |
| `html_sink_used` | false |
| `unlisted_element` | false |
| `content_attribute` | false |
| `text_hidden_or_altered` | false |
| `removed_address_shown` | false |
| `raw_html_missing` | false |
| `raw_html_altered` | false |
| `raw_html_outside_code` | false |
| `words_lost` | false |
| `message_count_differs` | false |
| `structure_differs` | false |
| `original_text_differs` | false |
| `run_date` | 2027-01-01 |
| `ci_run` | workflow tauri-build.yml, workflow_dispatch (vp001_scenario: true) on main, run 53188054779, head 6302a60, attempt 1: Ubuntu, Windows and macOS packaging all success |
| `retention` | GitHub retains this run's `vp-001-linux-baseline` and `vp-001-transcripts` artifacts only until 2027-04-01 |
| `evidence_artifact` | 2261cf5b780ea640433ee80372d7dbe7af6f10c6420e02e81bc4657d0dd4d6c3 -- SHA-256 of the retained file `docs/evidence/VP-001/artifacts/vp-001-run-53188054779-vp-s2-transcript.txt`, copied from run 53188054779's `vp-001-transcripts` artifact entry `vp-001-vp-s2-transcript.txt` |
| `feasibility_evidence_artifact` | 944c437f64c99b7ce87115a95788d1130615c2aa152984d3c1c8ab82cfb2f04c -- SHA-256 of the retained redacted file `docs/evidence/VP-001/artifacts/vp-001-run-53188054779-feasibility-transcript.txt`, copied from run 53188054779's `vp-001-transcripts` artifact entry `vp-001-feasibility-transcript.txt` |
