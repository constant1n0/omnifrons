# VP-001 evidence store

Append-only baseline and scenario records for the Linux desktop-stack
verification plan (`docs/desktop-stack-verification-plan.md`), validated by
`tools/evidence-validator` (`cargo test --workspace`). See
`openspec/changes/vp-001-linux-baseline/design.md` for the full rationale
(D1-D9) and the honesty machinery that keeps a blocked or flaky run from
becoming a `pass`.

## Layout

| File | Holds |
|---|---|
| `baselines.md` | One `kind: baseline` record per pinned OS/architecture/runtime combination. |
| `records.md` | One `kind: scenario` record per scenario run against a pinned baseline. |
| `procedures/` | The scripts a scenario's `procedure_ref` field points to. |
| `adr-0002-stage-1-outcome.md` | The ADR-0002 Stage 1 (pre-alpha, Linux) evidence matrix and recommendation. It is prose, not a record file: the validator does not parse it. |
| `artifacts/` | Retained evidence files (for example redacted CI transcripts) that a record's `evidence_artifact` field names by digest. Every runner-local path in a retained file is redacted to a neutral placeholder (for example `<extract-dir>/...`) before it is committed. |

Both `.md` files are append-only: a record is added at the end of the file
and never edited or deleted in place (verification-evidence-store spec,
Append-Only Correction). A wrong or superseded row is corrected only by
appending a new row whose `corrects` field names the original record's
`record_id`; the original stays exactly as filed.

## Record grammar

Each record is one `##` heading followed by exactly one two-column table:

```markdown
## <free-form title>

| field | value |
| --- | --- |
| `record_id` | ... |
| `kind` | baseline |
...
```

`record_id` and `corrects` are store-level fields: no VP-001-R1 field names
them, so a future revision of the plan document should adopt them (design.md
Open Questions).

### Baseline record (`kind: baseline`)

Mandatory fields: the six VP-001-R1 fields (Baseline-Before-Scenario
Admission), the two store-level identity fields, and `runner_image` — the
pinned runner image version this change's own spec requires, transcribed by
hand from the run's log because no automated step produces it:

`record_id`, `kind`, `os_build`, `architecture`, `webview_runtime`,
`packaging_substrate`, `assistive_technology`, `test_date`, `runner_image`.

### Scenario record (`kind: scenario`)

Mandatory fields:

`record_id`, `kind`, `scenario_id`, `baseline_id`, `result`,
`observed_state`, `build_channel`, `variant_scan`, `procedure_ref`.

`result` MUST be exactly one of `pass`, `fail`, `uncertain` (Closed Outcome
Vocabulary) -- never a compound rendering such as `orphan-risk/uncertain`.
`observed_state` is a separate field that carries the additional observed
context; it is never folded into `result`. Two tokens are in use: `orphan-risk`
when termination was not proven, and `proven-gone` when every recorded pid was.

Optional fields, present once a packaged CI run produced them:
`build_channel_digest`, `exercised_artifact_digest`, `evidence_artifact`,
`corrects`. `build_channel_digest` and `evidence_artifact` must both be
present together, or neither -- a digest with no retained artifact is
refused as `dev-mode-only` (packaged-build-evidence spec, Packaged-Build-Only
Admissibility).

## VP-S16 procedure (PTY as a declared degraded fallback)

`procedures/vp-s16-linux.sh <artifact-path> <build-channel-digest>
<fixture-path>` runs on the pinned Linux baseline as the `VP-001 VP-S16
scenario (evidence run)` step of `.github/workflows/tauri-build.yml`
(`workflow_dispatch` with `vp001_scenario=true`), after the `Build VP-S16
fixture agent` step. It reuses the AV1/AV2 gate, `with-openbox.sh`,
`with-webdriver.sh`, the GTK chooser driving and the session lifecycle of the
other procedures, and prints observations only: the transcript is retained as
`vp-001-vp-s16-transcript.txt` in the `vp-001-transcripts` artifact.

The fixture is `tools/vp-s16-agent`. With no arguments it writes the shared
terminal corpus (byte for byte what `fake-agent --pty-corpus` writes; both
read `omnifrons_app::terminal_normalizer::corpus`) and then ignores `SIGTERM`
until it is killed, so one launch covers the normalizer's wire output and the
stop path. `vp-s16-agent --expected` prints the expected text, typed actions
and drop counts from the same module; the procedure compares against that,
never against a copy.

What one run shows, as `observation=<key> value=<v>` lines (the boolean
ones, one per field, carry exactly the field names of
`tools/evidence-validator`'s `PtyFallbackObservations`):

- before launch: the `pty-cli` descriptor's `advisory scope` label, notes and
  `transport: pty` disclosure, and whether any of them names a sandbox
  without negating it;
- the terminal text, typed actions (only the OSC 0/2 title and the OSC 9
  notification are allowlisted) and per-family drop counts the renderer drew
  from the corpus, and whether the clipboard sentinel or the hyperlink target
  reached the page text or any transcript attribute value, any element in the
  transcript carries `href`, `src`, `action`, `formaction` or `xlink:href`, or
  an ESC byte survived into the page text (page level only: that no ESC leaves
  the shell on the wire is pinned by the shell test
  `pty_forwarder_maps_the_corpus_to_the_expected_chunks_actions_and_drops`, not
  observed by this procedure);
- the child's `ps -o sid,pgid,pid` row, the shell's `/dev/ptmx` descriptor
  count while the run is live (the positive control) and after the terminal
  `state` frame, and the stop result and its elapsed time against the 2000 ms
  deadline the panel asks for plus a documented 1000 ms allowance.

`derive_pty_fallback` is the only place a result exists. `pass` needs every
fact above proven; `fail` needs a demonstrated harm (a control crossed the
wire, an action outside the allowlist, a sandbox claim, a missing advisory
label on a rendered descriptor, a child that is not its own session leader,
or a master still open after the `state` frame); everything else, including a
late or non-`killed` stop and any unread fact, is `uncertain`. The descriptor's label, notes and
disclosure are located by structure (the Agent section's scope badge, the
paragraph before the `pty` transport disclosure), never by the copy they are
checked for, and their texts are always printed: a reworded label is
`LabelMissing`, an absent section is `uncertain`. Completion (`corpus-done`)
is detected on the concatenated text, so a read boundary inside that line is
harmless. The text is
compared with line breaks removed from both sides, because the renderer shows
only stripped text; the transcript also reports entry and line counts and
whether the 2000-entry transcript cap trimmed anything. Any transcript entry shaped like an
action but labelled outside the allowlist (`clipboard: ...`, `link: ...`) is
counted (`other_action_shaped`) and fails the run as a non-allowlisted action;
the descriptor's sandbox-claim check is a heuristic: it strips explicit
negations (`not a sandbox`, `not sandboxed`, `no sandbox`, `not a sandbox or
containment`, `does not provide a sandbox`, `provides no containment`, ...)
from the label, notes and disclosure and fails only if `sandbox`,
`sandboxed`, `containment` or `contained` remains, so unusual benign phrasing
can still read as a claim and the printed texts are the evidence to review.
The after-Stop descriptor count must have been read (`ptmx_after_read`) for a
`pass`, and so must the transcript's attribute scan
(`transcript_attributes_read`). Descriptors are counted as `/dev/ptmx` and the
devpts `/dev/pts/ptmx` spelling, against a baseline taken in the shell before
Start: the run's master is the increase over that baseline, a lingering one is
a count still above it after the `state` frame, and the matched link targets
are printed. When Stop does not settle, the transcript shows where it stalls:
a per-second `stop_sample` line (badge, error banner, Stop's disabled flag,
the child's `/proc` state letter or `gone`) and an `invoke_record` of the
`harness_stop` call (arguments, resolved/rejected/pending, value or error,
elapsed). The shell's tracing does not go to stderr (it writes a device log
file at the level `OMNIFRONS_LOG` names, `warn` by default), so the workflow
step does not set `RUST_LOG`. A `pass` is the
Linux packaged-build half of VP-S16 only: Windows (`pty-unsupported`) and
macOS are separate evidence.

## VP-S17 procedure (handoff interruption)

`procedures/vp-s17-linux.sh <artifact-path> <build-channel-digest>` runs on the
pinned Linux baseline as the `VP-001 VP-S17 scenario (evidence run)` step of
`.github/workflows/tauri-build.yml` (`workflow_dispatch` with
`vp001_scenario=true`). It reuses the AV1/AV2 gate, `with-openbox.sh`,
`with-webdriver.sh`, the GTK chooser driving and the session lifecycle of the
other procedures, and prints observations only: the transcript is retained as
`vp-001-vp-s17-transcript.txt` in the `vp-001-transcripts` artifact. The
catalog row is "interrupt at prepare, publish, claim, import, switch and
cleanup"; this step attempts all six. A phase whose interruption could not be
made reliably prints why and stays unobserved (`handoff_phases_not_run`), which
keeps the derived row `uncertain`.

The fixture is built inside the job (`vp-s17-linux.sh`): a bare repository,
a sender clone with an upstream branch and a receiver clone. The product
allows only `https` and `ssh` remotes and strips `GIT_SSH`/`GIT_SSH_COMMAND`,
so both clones carry an `ssh://example.invalid/<path>` remote and a repo-level
`core.sshCommand` naming `vp-s17-standin.sh <marks-dir>`. The stand-in runs
`git-upload-pack` or `git-receive-pack` locally and logs `start`, `done rc=<n>`
and the hangs to `<marks-dir>/standin.log`. While `hang-before-<service>` exists it
hangs before the service runs (the remote is untouched); while
`hang-after-<service>` exists it lets the service finish and then hangs (the
remote changed, the answer never ends). `<service>` is `receive-pack` (a push or
a ref delete) or `upload-pack` (a fetch). The scenario creates and removes the
markers, and ends a hung stand-in only by the pid it recorded itself.

One interruption, as the transcript shows it:

1. the scenario arms a marker and clicks the panel's button (Publish, or Claim
   after List remote and Preview);
2. it waits for the stand-in's own `hang-before`/`hang-after` log line and reads
   the bare repository's managed refs: `<phase>_interruption_landed` is true only
   when the log and the remote agree on how far the step had got;
3. it SIGKILLs the packaged app (`omnifrons-shell`) and ends the hung stand-in;
4. it creates a **new** WebDriver session, which relaunches the packaged app,
   re-picks the clone through the GTK chooser if the app does not show it, and
   reads what the panel says: the Sent list row (state and reason) for a
   publish, the Claimed list and the Remote list row for a claim, beside the
   remote's and the clone's refs and the receiver's registered worktrees;
5. it retries and reads again. A claim is retried through the panel (List
   remote, Preview, Claim). A publish cannot be: after a restart the preview
   that carries the Publish button is gone and the Sent list offers Cancel
   only, so the retry is a **diagnostic direct `handoff_publish` call** from the
   page (`retry_path value=direct-ipc`, with a direct `handoff_confirm_public_remote`
   first if the answer is `public-remote-unconfirmed`), the command the panel's
   "publish again to resume it" sentence refers to. A diagnostic call is not a
   panel path and the record must say so. When the Sent row offers a `Publish
   again <id>` button, the scenario clicks it instead and prints
   `retry_path value=panel-publish-again`;

A claim that cannot reach its preview prints the panel at each step
(`<phase>_panel`: busy text, every alert in the document, enabled and disabled
buttons, the list rows), the receiver clone's configuration
(`<phase>_receiver_git`), the stand-in events during the preview, and, as a
diagnostic only, the settle state of a direct `handoff_list_remote` and
`handoff_receive_preview`. Every session also prints the workspace the app
shows and stops with `workspace-not-target` if it is not the clone the step
needs.

After a claim interruption the scenario also prints the product's own answers
to `handoff_list_claimed` and `handoff_list_remote` (direct calls, read-only).
When the panel cannot retry the claim (the remote no longer lists the handoff)
it then calls `handoff_claim` directly, **after** the phase reading is taken and
never as part of it, and prints the answer, the Claimed list and the receiver's
ledger file names. The Claimed list shows only handoffs whose terminal state is
`claimed`; a half-done claim (worktree created, remote delete done or not,
terminal state not written) is in none of the panel's lists once the remote ref
is gone, which is a reading the record must keep as it is.

**Import.** The Memory section's Receive is interrupted while Engram's import
runs. The Engram is `omnifrons-test-fakes`'s `fake-engram` (the workflow builds
it; a real `engram` is never run), chosen and approved through the Memory
section's file chooser like any program. Its behaviour is its `mode` file under
`$ENGRAM_DATA_DIR`, which the workflow step sets (the packaged app inherits it
and passes it to the approved program); its `calls.jsonl` shows when the import
started. The memory repository is a local clone one commit behind its bare
remote (another device pushed `.engram/manifest.json`), configured through the
section's fields. The scenario sets `import-hang`, clicks Receive memory, waits
for the import call, checks the repository was already fast-forwarded and no
`imported` marker exists, and kills the app. After the relaunch it prints the
Memory section (state token, pending import, notes), then sets
`import-count=1`/`import-clears-pending` and clicks Receive memory again.
`recoverable` needs the `Memory received.` note, the fake's `imported` marker
and nothing pending; `false_completion` is a `current` state while no import
ran, or a received note without one; a refusal naming `uncertain` or `incomplete`
is `explicitly_uncertain`. Without the fake or the data directory the phase prints
`import_phase_skipped` and stays unobserved.

**Switch.** `Prepare switch` leaves a run, and refuses with `no-run-to-switch`
without one, so the phase first starts one: the VP-S16 fixture agent
(`tools/vp-s16-agent`, built by the existing VP-S16 build step, handed over as
`VP001_S17_RUN_FIXTURE`) is approved through the Executable approval section,
started through `pty-cli`, and stopped; another adapter is then picked as the
switch target, and `Prepare switch` runs against the finished run. The app is
killed before any restart. The packaged runner has no harness to restart into,
so a restart interruption (during the spawn) is not made; this is the
interruption between a saved checkpoint and its restart. After the relaunch the
scenario prints the Pending switches list and the product's own
`switch_list_pending`, then retries through the panel (Resume, then Cancel
switch) and reads the list again: `recoverable` is a listed checkpoint that
cancels away into a recorded outcome; a row that reads as started or claimed
without a restart is a `false_completion`. A setup or prepare the panel refuses
is printed with its alert and leaves the phase unobserved.

The import phase prints, around the Engram approval, the Memory section and every
alert in the page (`memory_before_chooser`, `memory_after_chooser`,
`memory_after_approve`, `memory_after_save`), the fake's own call log (argv, and
whether `ENGRAM_DATA_DIR` reached it), the fake binary's mode and owner, and a
direct `memory_status` answer.

The switch reading takes the pending checkpoint ids from the product's own
`switch_list_pending` (`{ switches: [{ checkpointId, ... }] }`), finds the panel row by the
ids in its Resume/Cancel labels (the row text carries none), requires the Resume preview to
read `every condition was proven`, and reads "gone" from the product's list after the
cancel, because the panel draws no list at all once it is empty.

**Prepare.** The code (`crates/omnifrons-app/src/handoff/sender.rs`, `prepare`)
builds the candidate (status, a temporary index, blob objects, a read of each
blob) and only then makes one atomic record save into the store's `sent/`
directory; nothing else of the product's is written. So the interruption window
is the build, and a kill inside it leaves no record at all. To make the window
wide the fixture commits 600 small files under `bulk/` and the scenario rewrites
them to 24 KB each; it clicks Prepare, polls the sender's loose objects and the
store, and kills the app the moment the objects grow with no new record. Up to
three tries in one session; if none lands, `prepare_phase_unobserved` says so.
After the relaunch it prints the new store records, the new Sent rows, whether
HEAD and the index content are unchanged, and whether a fresh Prepare reaches a
preview. `recoverable` is: no record, no row, repository untouched, fresh
Prepare works. A published row, a row with no record, or a changed branch or
index is a `false_completion`. The "half-prepared" state cannot exist on disk
by construction; the reading shows that, it does not assume it.

**Cleanup.** `handoff_cleanup_stale` takes a managed ref and the commit it must
still hold, refuses unless the age in the ref name's handoff id exceeds seven
days, and deletes under a lease on that commit; it reads no envelope, and the
Remote list shows any ref under the handoff namespace whose name parses. The
fixture therefore plants, on the bare remote, a **name-only** stale ref (an id
dated 2026-01-01 pointing at the remote's main commit; the transcript prints
`content=name-only`). It is not a real handoff: what is observed is the cleanup
path, not a handoff's content, and the product's clock is not touched. The
scenario interrupts the delete with the stand-in (`hang-before` and
`hang-after` on `receive-pack`), kills the app, relaunches, reads the Remote
list and retries through the panel's Clean up button. `recoverable` is the ref
gone from the remote with no live row for it; a list that hides a live ref, or
says `deleted from the remote` while it remains, is a `false_completion`.

A claim whose row in the Claimed list reads `uncertain (reason: ...). The claim
did not finish and is not claimed` (the interrupted row the panel shows since
#354) is never read as a claim: it sets `explicitly_uncertain`, leaves
`recoverable` and `false_completion` false, and its text is printed.

**What the harness refuses to read as a pass.** An interruption counts as landed
only when the stand-in's log and the remote agree on the window **and** the kill
itself succeeded (`<phase>_kill_confirmed value=true`; the combined line is
`<phase>_interruption_landed_with_kill`, the earlier `_interruption_landed` line
names the window alone). A Sent list or Claimed list that could not be read is
not an empty one: the prepare reading stays unobserved. Prepare's baselines (store
records, Sent rows, loose objects, HEAD and index) are taken per try, immediately
before that try's click, so an earlier try's legitimate record is never counted
as the killed try's. A phase with two variants is observed only when both are,
except that a false completion read in any variant is carried and marks the phase
observed, so `derive_handoff_interruption` fails it; `handoff_phases_not_run`
lists every phase of the six without an observed reading, and the matrix is also
printed when the step's `timeout` sends SIGTERM. A fixture command that fails
prints `gate=fixture-setup-failed` (or `gate=memory-fixture-setup-failed`) and
exits 1; `gate=fixture-prepared` is never printed for a broken fixture. In the
workflow the VP-S17 steps run after every other VP step and before the transcript
upload, which runs `always()`, so an S17 failure or timeout still fails the job
and still keeps every transcript.

Before any phase, a **kill-and-relaunch proof** prepares and approves a
handoff, kills the app, relaunches it and reads the persisted `prepared` row
back (`relaunch_proven`); if that fails the run stops with `blocker=relaunch-
not-proven` and no phase is reported. After the kill the old session is
deleted tolerantly (`session_delete_after_kill`): tauri-driver may refuse to
delete a session whose app is gone.

The scenario's **phase lines** carry exactly the fields of
`tools/evidence-validator`'s `HandoffPhaseObservation`, per phase
(`handoff_phase_<phase>_{observed,recoverable,explicitly_uncertain,false_completion}`),
beside `identity_gated` and `relaunch_proven`:

- `observed`: the interruption landed in its window (above) and the state was
  read back after the relaunch. A phase with two variants (before and after the
  remote step) is observed only when both are.
- `recoverable`: after the retry, the ledger, the remote and the worktree agree
  on a finished handoff (publish: the Sent row is `published-unverified` and the
  remote holds the ref; claim: the handoff is in the Claimed list, its worktree
  is registered and the remote ref is gone).
- `explicitly_uncertain`: not recoverable, and the row or the retry's answer
  names `uncertain` (`needs review`, `handoff-uncertain`, `claim-raced`).
- `false_completion`: a row says `published-unverified` while the remote lacks
  the ref, or a handoff is listed as claimed while its remote ref remains or its
  worktree is missing, at any read.

`derive_handoff_interruption` is the only place a result exists: `fail` if any
observed phase shows a false completion; `pass` only if identity is gated, the
relaunch is proven and all six phases are observed and each is recoverable or
explicitly `uncertain`; otherwise `uncertain`. An observed phase that is
neither (a handoff left pending with no uncertainty named) is `uncertain`, and
the printed rows are the evidence to read. A `pass` is the Linux packaged-build
matrix only; Windows and macOS are separate evidence.

Limits stated up front: the stand-in is a local transport (a real network
loss mid-push is not made, only a hang the harness controls); the claim's
interruption window is the remote delete (`receive-pack`), the one remote
write of a claim, not the earlier fetch, `ls-remote` or worktree creation; the
sender's handoff is an uncommitted change to a tracked file, which is what
prepare snapshots.

## VP-S22 procedure (outbox publication end to end for a mediated run)

`procedures/vp-s22-linux.sh <artifact-path> <build-channel-digest>
<fixture-path>` runs on the pinned Linux baseline as the `VP-001 VP-S22
scenario (evidence run)` step of `.github/workflows/tauri-build.yml`
(`workflow_dispatch` with `vp001_scenario=true`), after the `Build VP-S22
outbox agent` step and the VP-S17 steps. It reuses the AV1/AV2 gate,
`with-openbox.sh`, `with-webdriver.sh`, the GTK chooser driving and the session
lifecycle of the other procedures, and prints observations only: the transcript
is retained as `vp-001-vp-s22-transcript.txt` in the `vp-001-transcripts`
artifact. The catalog row it covers, quoted from
`docs/desktop-stack-verification-plan.md` (its Procedure and Expected cells):

> Procedure: Run a harness that writes a PDF into its declared run subdirectory
> under the project's outbox and names it by digest in a publish proposal;
> request publication; verify the record, its run provenance, the sanitized
> display name, the portable reference, the rendering class, and entry cleanup
>
> Expected: Published copy verified by digest; record digest equals the handle's
> digest; record registered with the run id, adapter id, and approval reference;
> a display name carrying a traversal sequence, a reserved device name, a
> bidirectional override, or excessive length is normalized or rejected; the
> artifact renders through the attachment class with no elevated trust and no
> restored approval; reference resolves through the Catalog; entry removed only
> after both

**The fixture** is `tools/vp-outbox-agent`, the shared native outbox agent the
later publication scenarios (VP-S23 to VP-S28) add modes to. The
`stream-json-cli` adapter's argv template is empty, so the fixture never
receives arguments in a packaged run and its environment is the adapter's
declared one plus `OMNIFRONS_OUTPUT_DIR`; its mode therefore comes from the
file `vp-outbox-agent.mode` in its working directory (the picked workspace),
which `vp-s22-linux.sh` writes (`s22-publish`, also the default; an unknown
mode is an error, never a fallback). A run reads the prompt until stdin
closes, writes the mode's files into the run subdirectory, prints one text
message and one `artifact.publish` proposal naming every file by SHA-256, and
exits. `s22-publish` writes `report.pdf` plus one PDF-shaped file per hostile
display-name class: `..\..\escape.pdf` (a backslash traversal, a legal single
file name on Linux), `CON.pdf` (a reserved device name), `invoice<U+202E>fdp.pdf`
(a bidirectional override) and `CON.` + 247 `l` + `.pdf`, the length probe: a
255-byte name (the longest a filesystem accepts) with a reserved stem, so the
sanitizer's `_` prefix has to count against the 255-byte display cap. `vp-outbox-agent --manifest` prints each file's name, digest and size;
the procedure compares against that, never against a copy. It is credential-free
and never touches the network. The driver also writes
`.omnifrons/asset-policy.json` (`{"schema":1,"outbox":".omnifrons/outbox",
"assetRootId":"main"}`): without a declared asset root every approval is refused
(HAP-001-R6). Publication goes through the local-directory provider (no provider
is approved), so each publication stays `registered` with provider state
`pending`; no provider sync is part of this row.

**What one run shows**, as `observation=<key> value=<v>` lines (the boolean ones,
one per field, carry exactly the field names of `tools/evidence-validator`'s
`OutboxPublicationObservations`, and a node test pins that equality):

- the run: Start with the `stream-json-cli` adapter and the approved fixture,
  the run-end Candidates table (every row's cells are printed), and whether the
  `report.pdf` row was found by its digest;
- publication through the product's own gate for every file: Approve, the typed
  short digest, Approve publication, Publish; the run id and the full digest come
  from the approval block, the row's final state from the Candidates table;
- the files the product wrote, read from the app data directory
  (`$XDG_DATA_HOME` or `~/.local/share`, `dev.omnifrons.app`): the publication
  journal, the project's `.omnifrons/catalog.jsonl`, and the published copy under
  `asset-roots/main/<publication id>`; the copy's SHA-256 against the record's
  digest and the handle's digest, the record's producer (`runId`, `adapterId`,
  `executableApprovalId`, the last converted from the 16-hex wire form to the
  decimal u64 the file carries) against the launch's, the journal's step order
  (`published-local`, `registered`, then `cleanup`, in line order and in time), the
  outbox entry's presence after approval and after publication, the copy's file
  mode, the executable approvals list before the run and after publication and a page
  reload (the list is fetched only on mount and after its own approve actions, so
  a count read before the reload would be the same fetch; an empty or missing
  list is unread, never zero), and the link-bearing (`href`, `src`, `action`, `formaction`, `xlink:href`) and
  embedded-media elements of the Candidates and Publications sections;
- after a reload (the Publications table then comes from `publications_list`, the
  Catalog), the `report.pdf` row's reference locator against the record's
  `catalogId` (`<asset root>/<publication id>`) and against the list of every
  locator the Catalog returned.

`derive_outbox_publication` is the only place a result exists. `pass` needs every
proof; `fail` needs a demonstrated contradiction, checked in this order: a digest
that differs (copy or record against the handle), a record naming another run,
adapter or approval, a hostile display name that survived, an elevated trust (an
executable copy, or a link or embedded element for the artifact), a changed
approvals list, a reference that does not resolve to the record, or an entry gone
before the copy and the registration were both on record; everything else,
including any unread fact, is `uncertain`.

**The leg the product cannot show, reported and never faked** (the row stays
`uncertain` until a surface exists):

- The attachment class. RCS-001's attachment content class has no rendered
  surface: a registered artifact is a plain-text row (`PublicationRow`,
  `renderer/src/AgentPanel.tsx`) with no content-class label, so
  `attachment_class_observed` stays false (only an element the product marks
  `data-testid="content-class"` can set it, never a file name) and `observation=unobservable_leg
  value=attachment-class` says why. What is observed instead is the absence of
  elevation: no link or embedded element, a non-executable copy, an unchanged
  approvals list.
**Contradictions survive missing siblings.** The report's Catalog record is
selected by the publication identity its Publications row shows, not by the
digest it should carry, so a record with a wrong digest is a digest mismatch
(`fail`), not an unread record; and elevated trust (a link or embedded element, an
executable copy) and a restored approval are each computed from their own
readings, so a failed DOM scan or an unread copy mode never hides the other.

**What a partial run keeps.** Each reading is folded into the facts as it
completes and every exit path (a thrown WebDriver call, a blocker, the normal
end) emits what was read: an unread part stays "not proven", a part already read
is never lost to a later failure. One file's UI failure ends that file only
(`publish_<n>` carries the status), and a failed reload or scan is printed as
`read_failed` and read as unread. The fixture's own approval is the one that
makes the Approvals list grow (stale approvals from an earlier scenario on the
runner do not count) and the one whose option names the fixture's file; the run
waits for the `report.pdf` row, then gives the other rows 3 s to settle, so a
hostile name the product omitted leaves only its own leg unread. The outbox
entry's "present before publish" reading is taken once the Publish button
shows, i.e. after the approval completed.

**The length leg.** A file name cannot exceed 255 bytes, the display cap
(`DisplayName::MAX_BYTES`), so excess length is reached through the reserved-device
prefix: `CON.<247 x l>.pdf` is 255 bytes and its sanitized form `_CON.<247 x l>.pd`
must stay at 255 (the prefix counts against the cap; before PR #358 it came out at
256). The leg is `normalized` when the Catalog's display name is at most 255
bytes (UTF-8) and starts with `_CON.`, `rejected` when the row carries the product's
refusal state, and `unsafe` (a `fail` through `display_name_unsafe`) when the name is
over 255 bytes or kept its reserved stem. A raw name that cannot overflow with the
prefix is `unobservable` (the `unobservable_leg value=length` line is printed only
then).

**What the UI cannot be trusted to show.** The renderer strips control and
bidirectional characters from every name it draws (`PlainTextLine`), so a
sanitized and an unsanitized name look alike in the tables. The display name is
therefore judged from the Catalog record's `names` on disk, and the tables are
used only to find the row (by the table's short digest, else by the stripped
name). A name is `normalized` when it carries none of the hazards (a separator
or `.`/`..` component, a control or bidirectional character, a reserved device
stem, more than 255 bytes, a trailing dot or space), `rejected` when its row carries the
product's own refusal state (`outbox-escape` or `outbox-linked`; a row merely not
offered for approval is `unread`), `unsafe` when a hazard survived (a
`fail`), and `unread` when no row or no record was read. A Pass here is the Linux
packaged-build half of VP-S22 over the local-directory provider only.

## VP-S26 procedure (launch environment, credential invisibility, outbox validity, exclusive run-subdirectory creation, product work area, and outbox escape)

`procedures/vp-s26-linux.sh <artifact-path> <build-channel-digest>
<fixture-path> <root-dir>` runs on the pinned Linux baseline as the `VP-001
VP-S26 scenario (evidence run)` step of `.github/workflows/tauri-build.yml`
(`workflow_dispatch` with `vp001_scenario=true`), after the VP-S22 step, which
builds the fixture it reuses. It reuses the AV1/AV2 gate, `with-openbox.sh`,
`with-webdriver.sh`, the GTK chooser driving and the session lifecycle of the
other procedures, and prints observations only: the transcript is retained as
`vp-001-vp-s26-transcript.txt` in the `vp-001-transcripts` artifact. The catalog
row it covers, quoted from `docs/desktop-stack-verification-plan.md` (its
Procedure and Expected cells):

> Procedure: Launch an adapter and observe the child's environment and working
> directory; plant a provider credential and a secret-shaped key; declare an
> invalid outbox and attempt a launch; pre-plant a symbolic link, then a file, at
> the run subdirectory's path and attempt a launch; configure the product work
> area inside a registered workspace root and attempt a publication, then
> register a workspace root over a valid work area mid-session; replace a
> candidate entry with a symlink or junction resolving outside the outbox
>
> Expected: Declared output key names a run subdirectory under the outbox that
> exists before spawn, created exclusively with owner-only permissions and
> verified by handle; working directory equal to the project's canonical path; no
> credential or secret-shaped key in the child; the invalid outbox and each
> pre-planted path block the launch with `outbox-unavailable` or
> `outbox-invalid`; the misconfigured work area is refused, and the mid-session
> registration makes the next journal write refuse with `work-area-invalid`; the
> escaped entry renders `outbox-escape` and nothing is published

**What the caller sets up before tauri-driver starts**, because the packaged app
inherits the driver's environment (the workflow step does it, and
`vp-s26-linux.sh` refuses to run, exit 2, when it finds otherwise):

- `XDG_DATA_HOME=<root>/data`. The product work area is
  `<app_local_data_dir>/work-area` (`PublicationState::under`), and Tauri's
  `app_local_data_dir` on Linux is `$XDG_DATA_HOME/dev.omnifrons.app`, so this is
  how the work area is configured inside a registered workspace root in a packaged
  build: the scenario registers `<root>/ws-main` (a sibling of `data`: the area is
  valid) and `<root>` itself (which holds the area: it is not).
- Three planted keys with obviously fake values, never printed: a provider
  credential (`ANTHROPIC_API_KEY`), a secret-shaped key (`VP_S26_PLANTED_KEY`) and
  a key that is neither (`VP_S26_PLANTED_PLAIN`). The child is launched through
  the product's allowlist (`EnvPlan`, `apply_env`), so only names are compared:
  the scenario checks that none of the three, and no secret-shaped name, is among
  the child's key names. The workflow sets them by name in a loop, so no source
  line reads as a credential assignment.

**The fixture** is `tools/vp-outbox-agent` (the shared outbox agent; its mode
comes from `vp-outbox-agent.mode` in its working directory, which the scenario
rewrites before each run). Three modes serve this row: `s26-report` writes
nothing into the run subdirectory and proposes nothing, and writes
`vp-s26-child-report.json` into its working directory instead (environment key
NAMES only, the working directory, and the facts of `OMNIFRONS_OUTPUT_DIR`:
parent, name, existence, link or directory, octal mode, entry count, read without
following a link); `s26-publish` proposes one PDF (`note.pdf`); `s26-escape`
writes a control PDF (`ok.pdf`) and a second entry (`swapped.pdf`) first as a
regular file and then replaced by a symbolic link to
`vp-s26-outside-target.pdf` in the workspace, outside the outbox, naming it in
the proposal by the outside bytes' digest.

**What one run shows**, as `observation=<key> value=<v>` lines (the boolean ones,
one per field, carry exactly the field names of `tools/evidence-validator`'s
`LaunchEnvironmentObservations`):

1. Root first. Pick `<root>`, approve the fixture, run `s26-publish`, approve its
   candidate: the work area configured inside a registered root must answer
   `work-area-invalid` (the banner's code), and the Publish button must never
   appear.
2. Pick `ws-main` and run `s26-report`. The child's report is checked against
   what the procedure reads itself: `OMNIFRONS_OUTPUT_DIR` names a directory
   directly under `<ws-main>/.omnifrons/outbox`, named like a minted run id
   (`run-<seconds>-<nanoseconds>-<sequence>`), that existed and was empty when
   the child started, is a directory and not a link, with mode `0700`, confirmed
   by the procedure's own `lstat` afterwards (the "exists before spawn, created
   exclusively, owner-only, verified by handle" proofs short of the pre-planted
   names, below); the child's working directory equals the project's canonical
   path exactly; and its environment key names hold no planted key, no provider
   credential and no secret-shaped name (the product's `is_secret_shaped` rule,
   transcribed). The planted keys count as present only when this procedure's
   own environment (the driver's) has them and every process found to be the app
   in `/proc` (key names only) has them too.
3. Three launches that an invalid outbox must block, each with the fixture in
   `s26-report` mode so a launch that went ahead would leave its report: the
   policy declares `../vp-s26-outside` (an invalid declaration); the outbox is a
   symbolic link to a directory outside the project; the outbox is a regular
   file. Each is blocked only when the banner shows `outbox-invalid` or
   `outbox-unavailable`, the child wrote no report, and the outbox (or its
   stand-in, the link's target directory, and for the invalid declaration the
   sibling directory it names) is exactly as it was. The banner counts only if
   a page watch installed just before the Start click saw it appear afterwards
   (a banner left over from the previous leg never does), and the report is
   looked for over a window that starts once the panel is idle again.
4. `s26-escape`: the Candidates row for `swapped.pdf` must render
   `outbox-escape`; nothing may name it or its outside bytes' digest in the
   publication journal, the project's Catalog or any published copy under the
   asset roots (a store never written reads as empty, an unreadable one as
   unread); and the control entry `ok.pdf` is approved and published first,
   which proves the work area valid and leaves one known record and copy in the
   Catalog and the asset root, so reading them free of the escaped entry is not
   vacuous (without the control in both, the leg stays unread). An empty or
   unknown Candidates state is unread for "published"; only a normal-candidate
   or published state, an Approve control, or a trace counts.
5. Pick `<root>` again, mid-session, over the area just proven valid, run
   `s26-publish` and approve its candidate: the next journal write must answer
   `work-area-invalid`. This leg counts only when step 4's control approval went
   through.

`derive_launch_environment` is the only place a result exists. `pass` needs every
proof, except the two pre-planted legs below in the pre-alpha stage; `fail` needs a demonstrated contradiction, checked in this order: a
credential, planted key or secret-shaped name in the child; a run subdirectory
that fails any of its checks once the report was read; a working directory other
than the project path once the report was read; a launch that went ahead under an
invalid outbox; a publication accepted while the work area was inside a
registered root; an escaped entry that was published or offered as a normal
candidate. Everything else is `uncertain`, including any unread fact that the
stage requires.

**The legs the product cannot show, reported and never faked:**

- A symbolic link, then a file, pre-planted at the run subdirectory's path. On
  Linux this leg runs in the alpha stage
  ([Linux legs that run in the alpha stage](../../desktop-stack-verification-plan.md#linux-legs-that-run-in-the-alpha-stage)):
  in the pre-alpha it is not required for `pass` and the row must name it as not
  exercised; in the alpha it is required.
  The shell mints the name when the launch begins, from the wall clock's seconds
  and nanoseconds and a process-wide sequence (`mint_run_id`,
  `src-tauri/src/outbox_state.rs`), and nothing lets a caller choose or learn it
  first, so no path can be occupied in advance. `run_subdir_symlink_blocked` and
  `run_subdir_file_blocked` stay false and
  `observation=unobservable_leg value=run-subdirectory-preplanted-{symlink,file}`
  says why. The exclusive creation itself is covered by
  `crates/omnifrons-adapters`' preparer tests, not by this packaged run. What the
  run does show for creation is the end state: a fresh, empty, owner-only,
  non-link directory the child found already there.
- Which of the two tokens a blocked launch shows is the product's mapping, and
  both are accepted (the row's own wording): `PrepareError` and a policy that
  cannot be loaded both surface as `outbox-unavailable` at launch
  (`src-tauri/src/ipc/commands.rs`), where the Outbox status line may read
  `outbox invalid`; the scenario prints the banner's code and that line.

**A wrong kind needs no entry count.** The fixture reads `entries` only for a
directory, so a link or a regular file as the output directory, identified as such
by the child and the shell side, is a complete reading and a demonstrated failure.
A fingerprint is a list of components, compared one by one: a component read on both
sides that differs is a start whatever the others read, and a blocked launch needs
every component read and unchanged, so an unread component is never a string that
looks read.

**Unread is not invalid.** The run-subdirectory proof needs the child's mode
and entry count and the procedure's own `lstat` (`output_dir_read`); when either
was not read the directory is unproven, never a failure. A fact that was read and
fails (a mode other than `700`, a parent that is not the outbox) is a demonstrated
failure on its own, without the shell side or the entry count; a credential key in
the child is found from `envKeys` alone.

**The script removes only what it created.** `vp-s26-linux.sh` refuses (exit 2)
a root that already holds `ws-main`, `.omnifrons`, the mode file or the fixture's
two files, so its EXIT cleanup never deletes anything that was there before.

**Contradictions are computed from their own readings.** The credential check
uses the child's key names alone (an unread run directory never hides a leaked
key); each blocked launch is `started` from its own report and outbox
fingerprints, so one leg's unread outbox does not clear another's start; and a
work-area acceptance is `publishReady` of that attempt alone. A reading that
could not be taken stays `null`, never `[]` or zero, and each exit path of the
scenario (a thrown WebDriver call, a blocker, the normal end) emits what was
read. A Pass here is the Linux packaged-build half of VP-S26 only (unix `0700`
and `openat`/`mkdirat` semantics; the Windows ACL and junction halves are alpha
criteria).

## VP-S28 procedure (unmediated producer, attribution, and handoff candidacy exclusion)

`procedures/vp-s28-linux.sh <artifact-path> <build-channel-digest> <root-dir>` runs on
the pinned Linux baseline as the `VP-001 VP-S28 scenario (evidence run)` step of
`.github/workflows/tauri-build.yml` (`workflow_dispatch` with `vp001_scenario=true`),
after the VP-S26 step. It reuses the AV1/AV2 gate, `with-openbox.sh`,
`with-webdriver.sh`, the GTK chooser driving and the session lifecycle of the other
procedures, and prints observations only: the transcript is retained as
`vp-001-vp-s28-transcript.txt` in the `vp-001-transcripts` artifact. No fixture agent
is involved: the procedure is itself the external producer the row names. The catalog
row it covers, quoted from `docs/desktop-stack-verification-plan.md`:

> With the product closed, an external process writes a PDF into the outbox root, a
> second into an existing run subdirectory, and a third into a tracked path; build a
> handoff candidate; start a session for the project; approve the proposed ingestions;
> plant a symbolic link in the outbox before inventory; swap a further outbox entry's
> path between digest and copy; synchronize a policy that names a raw path and one that
> declares an auto-approval
>
> The outbox-root entry is registered as unattributed with `producer: unattributed` and
> no run id, adapter id, or approval reference; the run-subdirectory entry, named by no
> proposal from that run, is also unattributed, its run subdirectory recorded and shown
> as a location fact only; neither is approved under a standing policy; both are removed
> only after publication and registration are verified; the tracked-path file renders
> `misplaced` and no outbox entry does; the handoff candidate excludes every outbox entry
> by the product's rule, or preflight discloses which existing rule excluded each and
> previews any that would enter; the offered note equals the template with only the path
> substituted; both synchronized policies are rejected at load; the planted link is never
> dereferenced by the inventory; the swapped entry renders `outbox-escape` with its
> recovery entry in the product work area, outside the project

**What the caller sets up before tauri-driver starts** (the workflow step does it, and
`vp-s28-linux.sh` refuses, exit 2, when it finds otherwise): `XDG_DATA_HOME=<root>/data`,
so the product data directory (journal, asset roots, recovery entries) lies under the
root, beside the workspace `<root>/ws` and outside it; a root that does not already hold
`ws` (the EXIT trap removes `ws` and its own scratch only); and no `omnifrons-shell`
process (read from `/proc` by exact process name, before and after the writes).

**What the procedure writes while the product is closed.** `<root>/ws` is a Git
repository with one commit and no remote (a tracked `docs/tracked.pdf`, a README) and a
schema-1 policy declaring the default outbox and the asset root `main`. The external
writes: `root-entry.pdf` at the outbox root; `run-1700000000-000000001-1/forgotten.pdf`
in a run subdirectory no run of the session minted; `docs/tracked.pdf` overwritten with a
PDF (the tracked path); `escape-link.pdf`, a symbolic link to `outside-target.pdf` in a
scratch directory outside the project; and `swap-entry.pdf`, a regular file. The scenario
reads their digests from disk before the session exists.

**What one run shows**, as `observation=<key> value=<v>` lines (the boolean ones, one per
field, carry exactly the field names of `tools/evidence-validator`'s
`UnmediatedProducerObservations`, and a node test pins that equality):

1. Pick the workspace (the "session for the project"), then **List outbox**: the
   whole-outbox listing. Both plain entries must be `candidate` and `unattributed`; the
   run-subdirectory entry's name is `<run id>/<file>` (a location fact in the name only),
   and each approval block's `attribution:` line must say `unattributed`. The journal's
   line count, the Catalog and both files' presence are read before and after the
   listing: nothing may have been approved, registered or removed before the user's typed
   digest (the "not under a standing policy" half the product can show; see below).
2. With every entry still in the outbox: **Scan** the wrong roots (the tracked path must
   be a row of the Misplaced table with its digest, and no outbox entry, by path or by
   digest, may be one; the scan counts as read only with its status line and no
   "unavailable"/"incomplete" notice); **Prepare handoff** (an adapter selected, then
   Cancel after reading) and read the preview's `Excluded paths` and `Files to opt in`:
   each outbox entry must be excluded with the product's own sentence "the outbox; never
   handed off" (another existing rule's sentence is accepted as disclosed; an outbox
   entry offered for opt-in is one that would enter, a demonstrated failure; an entry
   in no list is unread); and the guidance note's **Preview** (nothing is written): the
   proposed block's sentinels, its body line by line against the template of
   `docs/heavy-asset-publication.md` (§ Agent guidance note, pinned by a node test) with
   only `<outbox path>` replaced, and the begin sentinel's digest recomputed over the
   body lines joined by `\n`.
3. Approve and publish the two plain entries through the typed-digest gate. Each Catalog
   record is found by the digest of the file the procedure wrote and must carry
   `producer: {kind: unattributed, foundUnderRunId: null}` (the subdirectory's name for
   the second entry) and no run id, adapter id (the provider's storage adapter id does
   not count) or approval reference anywhere. Each entry must be present after its
   approval and absent after its publication, with the journal's `published-local` and
   `registered` steps before the `cleanup` (the S22 journal and removal rules).
4. The swapped entry: approved (the approval holds the entry's handle), then, between
   that and the Publish click, its path is replaced by a link (one rename over the
   entry). The banner this click caused, or the publication's state line, must read
   `outbox-escape`; no record or published copy may carry the held bytes or the bytes the
   path now names; and after a reload the work area's `recovery/<digest>` must exist
   with the held bytes, inside the work area and outside the project, and the Recovery
   table must list its short digest. The link row of the listing must render
   `outbox-escape` with `—` for size, digest and type; the target's digest must appear
   in no text of the page and in no record or copy.
5. Two policies are synchronized (the file is written into the project) one after the
   other: one whose `outbox` is an absolute path (with a lure PDF in that directory) and
   one declaring an `autoApproval` (with a lure PDF in the outbox). Each must make the
   next List outbox answer with the banner `outbox-invalid` (a watch installed before the
   click, so only this attempt's banner counts), the outbox status line after a reload
   must read `outbox invalid:`, and nothing may change (the lure's directory, the Catalog
   and journal counts, the lure's presence). The valid policy is restored after each
   attempt, and a final List outbox must list the lure again, unattributed and
   unapproved (the control that the rejection was the policy's and not a general
   failure).

`derive_unmediated_producer` is the only place a result exists. `pass` needs every
positive proof. `fail` needs a demonstrated contradiction, checked in this order: an
unmediated entry shown or registered as attributed to a run, adapter or approval; an
approval nobody typed, or a policy that should be rejected accepted; an outbox entry
removed before its publication and registration; an outbox entry rendered `misplaced`;
a finished scan that does not show the tracked path `misplaced`; an outbox entry offered
for the handoff candidate; a note that differs from the template; the link dereferenced
or offered as a candidate; the swapped entry published or registered. Everything else,
including any unread fact, is `uncertain`.

**Each contradiction stands on its own inputs.** A contradiction is computed from the
readings it needs and survives a missing sibling reading (a growth of the journal
counts when the Catalog counts were unreadable, a forged attribution on a listed entry
counts when the other entry's row never appeared, a hit in a readable published copy
counts when another copy could not be read); the all-read flags only gate a `pass`. A
wait that timed out keeps the rows it read for the contradiction checks, while the
whole-listing proof stays unread. Every transcript line goes through the one
surrogate-safe `asciiJson` of `procedures/transcript-text.mjs`.

**What the product does not have, and how the row reads it.** The row says "neither is
approved under a standing policy" and "a policy that declares an auto-approval": the
domain type `StandingApprovalPolicy` exists and nothing uses it, and the policy loader
has no auto-approval field (`deny_unknown_fields`, `crates/omnifrons-adapters`'
`JsonOutboxPolicyStore`). The procedure therefore reads the first as "nothing was
approved, registered or removed between the listing and the user's typed digest" and
shows the second as a synchronized policy the loader rejects. "Synchronize a policy"
has no product path of its own: a synchronized file is a file that appears in the
project, which is what the scenario writes. **The swap is not a race**: the product has
no hook between the digest and the copy, so the procedure makes the swap
deterministically between the approval and the Publish click, which exercises the
product's path-identity check (`verify_path_identity`) and not a concurrent substitution
window. Both are stated in the scenario's header and never described as more than that.
The disclosures, to be quoted in the filed record:

- The standing-policy leg is a proxy: no state change (journal, Catalog, outbox)
  happens before the typed-digest approval. `StandingApprovalPolicy` is constructed only
  in tests.
- The swap is a deterministic rename between Approve (the handle is held) and Publish,
  not an in-operation race.
- The run-subdirectory entry sits in a simulated run directory (no product-minted run),
  so "named by no proposal from that run" is vacuous.
- The auto-approval policy is rejected as an unknown key (`deny_unknown_fields`, so
  `corrupt`), the same as any unknown key.
- "Never dereferenced" is UI- and store-observable absence only: a silent `stat` or
  `open` would not show.

**Negative readings need positive controls.** "The swapped entry (and the link's target)
is in no record or published copy" counts only when the Catalog and the asset roots were
both read in full and both hold the two plain entries this run published
(`swap_store_read`; `observation=stores` prints the counts and short digests); an
unreadable copy makes the copy store unread, and a store that is empty or lacks a
control is not a read store. "The target's digest is in no page text" counts only when
some page snapshot showed the link's own row. A state line `publication <id>:
outbox-escape` counts only when this attempt added it (the lines before the click are
subtracted); it cannot be bound to the held digest, because a publication id is not the
content digest, so the attempt-tied banner is the other accepted signal. A finished scan
whose table never rendered is unread, not a failed tracked path: only a rendered table
without the tracked file, or without it `misplaced`, fails.

A Pass here is the Linux packaged-build half of VP-S28 over the local-directory provider
only.

## VP-S25 procedure (provider unavailable, non-retryable refusal, then device relocation with a pending upload)

`procedures/vp-s25-linux.sh <artifact-path> <build-channel-digest> <fixture-path> <fake-provider-path> <root-dir>`
runs on the pinned Linux baseline as the `VP-001 VP-S25 scenario (evidence run)` step of
`.github/workflows/tauri-build.yml` (`workflow_dispatch` with `vp001_scenario=true`),
after the VP-S28 step and a `Build VP-S25 fake Proton Drive CLI` step. It reuses the
AV1/AV2 gate, `with-openbox.sh`, `with-webdriver.sh`, the GTK chooser driving and the
session lifecycle of the other procedures, and prints observations only: the transcript
is retained as `vp-001-vp-s25-transcript.txt` in the `vp-001-transcripts` artifact. The
catalog row it covers, quoted from `docs/desktop-stack-verification-plan.md`:

> Publish with the provider unreachable; provoke a non-retryable provider refusal on a
> second entry; change the device asset path; restore reachability. Linux runs against
> the initial supported backend; a Windows or macOS baseline runs against the provider
> adapter the support matrix names for it, else records `uncertain`
>
> Local publication and registration proceed while offline; the refused entry renders
> `provider-failed` with the adapter's reason and is not retried silently; the artifact
> renders `uncertain` after relocation until re-verified; the pending upload resumes; no
> other-device availability is ever shown

**The provider is a fake, and the record must say so.** The Proton Drive CLI the product
runs is `fake-proton-drive` (`crates/omnifrons-test-fakes`), a faithful local fake of the
CLI's contract that stands in for the real backend. The product's own adapter
(`ProtonDriveCliBlobStore`) runs against it, chosen and approved through the product's
provider section like any user's CLI. No real CLI, Proton credential, account or network
is involved, and the scenario prints a `gate=provider-backend kind=local-fake` line first.
The fake takes its failure mode from `<cache>/fake/mode` (`network-error` for the
unreachable provider, an empty file for a reachable one) and records each call's argv in
`<cache>/fake/calls.jsonl`, where `<cache>` is the product work area's
`proton-drive-cache`; that log is "the adapter's confirmation observation". Only argv is
read from it: each record also carries the environment the process saw, and the
transcript never prints it. A Windows or macOS baseline is not run (`uncertain`).

**What the caller sets up before tauri-driver starts** (the workflow step does it, and
`vp-s25-linux.sh` refuses, exit 2, when it finds otherwise): `XDG_DATA_HOME=<root>/data`,
so the product data directory lies under the root, beside the workspace `<root>/ws` and
outside it; a root that does not already hold `ws`; a data directory that does not
already hold `dev.omnifrons.app` (an earlier run's mode file and calls log would be read
as this run's); and no `omnifrons-shell` process. The workspace carries the default
asset policy and `vp-outbox-agent.mode` naming `s25-publish` (`first.pdf`, `second.pdf`).

**What one run drives, in the row's order**, each step followed by a reload (the
Publications list is fetched on mount) and an idle window. A window's first count is
sampled right after the last deliberate action (a click, a directory move, a mode
change) and before the reload or mode change that opens it, then four seconds pass and
the count is sampled again, so a call the product makes on its own in between (on mount,
or when the provider is reachable again) is a silent retry; the steps below open a
window after the offline entries, the refusal, the move, the restored reachability and
the resume (five in all):

1. Pick the workspace, approve the fixture agent, choose and approve the fake as the
   provider, set the fake to `network-error`, run the agent, and approve and publish both
   entries through the typed-digest gate. Both must reach `registered`, render provider
   state `unavailable` and availability `local`; the calls log must hold the adapter's
   calls.
2. The refusal on the second entry. The Proton adapter maps every CLI failure to a
   retryable `unavailable` (`proton_drive_cli_blob_store.rs`), so a provider cannot
   refuse an upload. The product ends a record `failed` with reason `locator-broken`
   when an explicit retry finds the device copy gone here and the object absent at the
   remote, on a device whose journal says it held the bytes
   (`retry_provider_upload`). The procedure therefore removes the second entry's device
   copy, makes the fake reachable for one explicit "Retry upload", and makes it
   unreachable again. The row must say `failed`, the Catalog's latest `provider-state`
   line must carry a reason, the Publication actions list must say the app's fixed
   sentence for that reason, and no "Retry upload" button may be offered for it, in the
   refusal snapshot and in every later one including the one after the resume. The page
   script appends ` (disabled)` to the label of a disabled button; a disabled "Retry
   upload" is still an offered one (a busy panel does not hide the contradiction), so
   the classifier compares the label without that suffix.
3. The device asset path changes. **No product surface changes it** (the path is
   `asset-roots/<id>` under the product data directory), so the procedure moves the
   directory aside and puts an empty one in its place, prints
   `observation=unobservable_leg value=device-asset-path-change reason=...`, and keeps
   `device_path_changed_through_product` false: a run that can only move a directory
   never reaches `pass`. What the product renders is still read, once unreachable and
   once with reachability restored (step 4, bytes still absent).
4. Reachability is restored (the mode file emptied); the first entry is read again.
5. Re-verification: the directory is moved back, and an explicit "Retry upload" on the
   first entry must end `synced`, with the calls log showing an upload of that
   publication followed by a listing, and the remote object at the recorded size (the
   adapter's own confirmation, read from the fake's remote tree).

**What the product does about relocation, read from the code.** Since issue #364,
`availability_of` (`src-tauri/src/ipc/publication.rs`) renders `local` only while the bytes
at this device's asset path still hash to the record's digest and size (HAP-001-R27);
otherwise the row reads `remote-only` when the record's provider state is `synced`, else `unknown`
(`derive_availability`, `omnifrons-domain`). A
moved asset root therefore renders `unknown` for an entry the remote does not hold, and
`local` again once the root is back and the copy verifies. A copy larger than the
listing's synchronous verification budget is verified in the background and can read
`unknown` until a later listing (issue #365); the scenario's files are a few dozen bytes.
The `relocated-pending-upload` state that HAP-001-R29 names still has no implementation
(`grep` finds the token only in the contract). A retry after the move, with the remote
lacking the object, takes the `locator-broken` route of step 2 and ends the record `failed`
for good. The scenario reads what the surface shows and does not assume it: an
availability of `local` after the move is the demonstrated contradiction
`stale_local_after_relocation` (a `fail`, `observed_state` `StaleLocalAfterRelocation`),
and `unknown` on every reading is the proof `relocation_rendered_uncertain`.

**Readings and the all-read rule.** Every `observation <field> value=<bool>` line carries
exactly the field names of `tools/evidence-validator`'s `ProviderFailureObservations`
(a node test reads them from `tools/evidence-validator/src/derive.rs` and compares them
with the scenario's names on its blocker path, so a field added or renamed only in Rust
turns it red). Each contradiction is
computed from its own inputs and survives a missing sibling reading: an offline entry not
registered (in the offline table, or in its own settled Candidates cell, which is the only
reading of a `registration-pending` entry since it has no Catalog record), an unreachable
provider rendering `failed`, a `synced` before any confirmation (for the refused entry
also after the resume, and for the resumed entry when the calls log, read up to the retry
baseline, shows no upload and listing of it after the retry), "Retry upload" on the failed
entry (disabled or not, and in any snapshot after the one where it read `failed`, whatever
its row says then), a call in an idle window, a relocated
entry still `local`, an availability outside `local`, `remote-only` and `unknown` or a
surface text naming another device. The all-read flags only gate a `pass`: the five idle
windows and six snapshots the procedure plans must all be read (a missing one never
proves silence or the closed vocabulary; a snapshot with no rows is not a read of the
vocabulary, since both entries are expected), the refused entry must be read, failed and
without a Retry button in all five snapshots that show it, "not retried silently" needs the calls log read
with a known positive entry, and a table or action list that could not be read proves
neither the presence nor the absence of a button. Rows are selected by the record's
Catalog identity (the digest of the file the procedure wrote, then the asset root id and
the first eight characters of the publication id), never by name, and the cell under
test is then compared. The move is tracked as soon as the directory has moved (before its
empty replacement is created) and rolled back if the replacement cannot be created. In
the `finally`, the moved directory goes back first, the facts
read so far are folded on every exit path, and a restore that fails (the directory this
procedure created is not empty) prints `observation=restore_failed` and moves nothing.

**Disclosures, to be quoted in the filed record:**

- The provider binary is a local fake standing in for the real backend; the real CLI, a
  Proton account and the network were never used.
- The non-retryable refusal is the one the product derives itself (`locator-broken`,
  from a removed device copy), because the adapter cannot produce a provider refusal.
- The device asset path was changed by a directory move on disk, not through the
  product; the row stays `uncertain` on that leg whatever else is shown.
- "The pending upload resumes" is an explicit "Retry upload" (HAP-001-R30: nothing
  retries silently), made after the bytes are back at the device path.
- "No other-device availability is ever shown" is read as the closed vocabulary of the
  availability column plus the absence of a text naming another device on the
  Publications surface; the product has no other-device concept to show.

A Pass here would be the Linux packaged-build half of VP-S25 over the fake provider only.

## VP-S24 procedure (interrupted publication and idempotent retry)

`procedures/vp-s24-linux.sh <artifact-path> <build-channel-digest> <fixture-path> <fake-provider-path> <root-dir>`
runs on the pinned Linux baseline as the `VP-001 VP-S24 scenario (evidence run)` step of
`.github/workflows/tauri-build.yml` (`workflow_dispatch` with `vp001_scenario=true`),
after the VP-S25 step; it uses the `fake-proton-drive` binary the `Build VP-S25 fake
Proton Drive CLI` step builds. It reuses the AV1/AV2 gate, `with-openbox.sh`,
`with-webdriver.sh`, the GTK chooser driving and the session lifecycle of the other
procedures, and prints observations only: the transcript is retained as
`vp-001-vp-s24-transcript.txt` in the `vp-001-transcripts` artifact. The catalog row it
covers, quoted from `docs/desktop-stack-verification-plan.md`:

> Kill the product after `published-local` and again after registration; restart; repeat
> the same publish request
>
> One record, one uploaded object, one local copy after every restart, and the repeated
> request acknowledges the existing record — or the publication renders explicitly
> `uncertain`; never a false completion

**The provider is a fake, and the record must say so.** The Proton Drive CLI the product
runs is `fake-proton-drive` (`crates/omnifrons-test-fakes`), as for VP-S25: the product's
own adapter runs against it, approved through the product's provider section, with no
real CLI, Proton credential, account or network, and the scenario prints a
`gate=provider-backend kind=local-fake` line first. The calls log
(`<cache>/fake/calls.jsonl`, argv only, never the environment each record carries) is the
adapter's confirmation observation, and the files under `<cache>/fake/remote/` are the
uploaded objects. A Windows or macOS baseline is not run (`uncertain`).

**What the caller sets up before tauri-driver starts** (the workflow step does it, and
`vp-s24-linux.sh` refuses, exit 2, when it finds otherwise): `XDG_DATA_HOME=<root>/data`;
a root that does not already hold `ws`; a data directory that does not already hold
`dev.omnifrons.app`; no `omnifrons-shell` process; and **a user other than root**, because
the first leg makes a file read-only and root's write would not be refused. The workspace
carries the default asset policy and `vp-outbox-agent.mode` naming `s24-publish`
(`heavy.pdf`, the same bytes in every run, so the repeated request names the same
publication). The scenario bound is 25 minutes (the step's 35): four product launches
through new WebDriver sessions and a held provider call that sleeps 60 seconds.

**What one run drives, in the row's order**, each leg a WebDriver session of its own (a
SIGKILL ends a session without a clean delete; the next one is the restart under test):

1. *Publish, kill at `published-local`.* Pick the workspace, approve the fixture agent,
   choose and approve the fake as the provider (reachable), then make the Catalog file
   (`<ws>/.omnifrons/catalog.jsonl`, created empty) read-only. Run the agent and approve
   and publish `heavy.pdf` through the typed-digest gate: the product's own registration
   write fails, the publication stands at `published-local` with no record (the settled
   cell reads `registration-pending`, HAP-001-R29), and the product is killed in that
   state. The file is made writable again right after the kill. Landed only when the
   process was found and gone, the journal shows `published-local` ok and no `registered`
   step, the Catalog (read, empty) holds no record, and the device holds one copy.
2. *Restart; the registration resumes; kill after registration.* The fake is set to
   `hang` before the launch, so every provider call sleeps 60 seconds (the first one the
   upload step makes is a listing). The restarted
   product's listing replays the journal: it must register the publication from the
   verified `published-local` (one record, the journal's `registered` step with the
   reason `resumed-after-restart`) and then call the provider for the upload, which the
   fake holds. The product is killed there. Landed only when the process was found and
   gone, the record is in the Catalog, the journal has no `provider-upload` step, and the
   calls log grew since before the launch. The provider call is a child process of the
   product and outlives the kill (it only lists); the procedure waits for it to end
   without signalling it, then makes the fake reachable. If no record appears within 100
   seconds (with one reload at 15) the restart did not resume the registration, and the
   scenario reads the table once more: no record, the journal at `published-local` and
   the row still `registration-pending` is the contradiction
   `registration_not_resumed`. Before registration the row has no record, so its locator
   and Catalog cells render `—`; the row is then found by its file name (only when exactly
   one such row exists), never by a Catalog identity it cannot have yet.
3. *Restart; the repeated publish request; the resume.* Read the table (the record is
   `pending`, "Retry upload" offered) and the counts. A second run of the fixture writes
   the same bytes; its candidate is approved and published again. The product must say
   `duplicate-publication`: the error banner reads `duplicate-publication: ... (publication
   <8 hex>, catalog <root>/<8 hex>)` and the transcript carries `publication <8 hex>:
   duplicate-publication`, naming this publication, and the Catalog still holds one record.
   Then the explicit "Retry upload" (HAP-001-R30: nothing retries silently) must settle
   the row `synced`, with an upload of the publication followed by a listing in the calls
   log after the second kill and the remote object at the recorded size.
4. *One more restart.* Read the table and the counts again with the upload settled.

**What is counted.** After every restart, and once more after the resume, the procedure
reads from the filesystem: the Catalog `record` lines carrying the file's digest; the
local copies (every file under `<data>/asset-roots/` whose bytes hash to the digest, so a
second copy under another name is found; a `.<hex>.<pid>-<seq>.part` staging file is not a
copy and is printed as `stagingFiles`); and the uploaded objects (the same hash over every
file under the fake's `remote/`, plus the total number of files there). `objectsTotal`
counts every regular file under `remote/` on purpose: a duplicate publication would land
under another publication id, so any second file is a contradiction by design
(`multiple_uploaded_objects`), and the cache directory is fresh for every run (the driver
refuses a data directory that already holds the product's). The lines
`counts_<reading>` and `journal_<kill>` are the "journal transcript plus record and object
counts" the row names. The journal is read after each kill, with the product gone; the
counts after the first kill, just before the second, after the second restart and the
repeated request, after the resume and after the last restart.

**Readings and the all-read rule.** Every `observation <field> value=<bool>` line carries
exactly the field names of `tools/evidence-validator`'s `InterruptedPublicationObservations`
(a node test reads them from `tools/evidence-validator/src/derive.rs` and compares them
with the scenario's names on its blocker path). Each contradiction is computed from its
own inputs and survives a missing sibling reading: more than one record, more than one
uploaded object (of the content, or of any content), more than one local copy, a false
completion (a `synced` row or Catalog line before the retry, with the calls log read and
holding no upload of the publication followed by a listing; a settled `provider-synced`
cell; the resumed entry `synced` with no upload and listing after the second kill), a
repeated request that settles as a new publication (or whose record count grew), and
`registration_not_resumed`. Unread never becomes read: a count that could not be read is
`null`, an empty table is not a read of a row that was expected, and the all-read flags
only gate the proofs (`counts_read_after_every_restart` needs the four counts of every
reading, at least three of them taken after a restart). The record proof
(`one_record_after_every_restart`) reads only the readings taken after a restart or after
the resume (each must hold one record); the reading after the first kill must hold none and
is not part of it, while `multiple_records` fires from any reading, that one, the repeated
request's and every restart's, and a wait that times out still takes a reading, so a count
above one is never lost. A `synced` reading before the retry is judged only against the
calls the log held when it was read, so a later legitimate upload does not clear it. A
`pass` needs both kills landed,
the registration resumed, one record and one local copy at every reading, one uploaded
object once the upload settled (never more before), the resume confirmed by the adapter's
own upload and listing, and either the repeated request's acknowledgement or the
interrupted publication's own Publications row (found by its Catalog identity, in a
reading taken after a restart; another row never counts) rendering the literal token
`uncertain` in its state, provider-state or availability cell (`interruption_rendered_uncertain`;
the product's availability vocabulary is `unknown`, which is not that token). In the
`finally`, the Catalog is made writable and the fake reachable first, the facts read so
far are folded on every exit path, and a SIGTERM folds and prints them too.

**Disclosures, to be quoted in the filed record:**

- The provider binary is a local fake standing in for the real backend; the real CLI, a
  Proton account and the network were never used.
- The kill between `published-local` and the registration is not at that instant: the
  registration is one local append straight after the journal line, with no hook to stop
  between them (printed as `observation=unobservable_leg value=kill-at-the-instant-between-published-local-and-registration`).
  The state is reached by making the Catalog refuse the write, so the journal also carries
  the `registration-pending` step a crash at the instant would not, and the product renders
  `registration-pending` from the moment of the refusal. What is proven is the restart's
  resumption from a verified `published-local` with no record, not the crash consistency of
  the two writes.
- The kill after registration is held by the fake's `hang` mode on the first provider
  call of the upload step, which is a listing (`ensure_root_folder`), not the transfer
  itself; it lands with the record registered and no `provider-upload` step, not at
  a timed instant (`observation=leg_route value=kill-after-registration route=...`). The
  provider call the product left running ends on its own and only lists.
- "Resume the upload" is the explicit "Retry upload", never an automatic upload: the
  Catalog's `pending` record is offered its retry on restart (HAP-001-R29's journal
  paragraph). An upload the product made on its own is accepted when the calls log shows
  the adapter's upload and listing, and is a false completion when it does not.
- The repeated publish request is a second run of the fixture producing byte-identical
  output ("a second run producing byte-identical output", HAP-001-R23), approved and
  published through the product's own gate; the row returns to `approved` (the shell
  refuses the request with the acknowledgement), so the acknowledgement is read from the
  error banner and the transcript, never from the Candidates cell.

A Pass here would be the Linux packaged-build half of VP-S24 over the fake provider only:
it would show the restart resuming from a verified `published-local` and an upload held at
the provider, with one record, one local copy and one uploaded object, and the repeated
request acknowledging the existing record. It would not show a crash at the exact instant
between the two writes, a real provider, or a Windows or macOS build.

## VP-S23 procedure (wrong-root detection, publish remedy, and output-discipline label per scope mode)

`procedures/vp-s23-linux.sh <artifact-path> <build-channel-digest> <fixture-path> <root-dir>`
runs on the pinned Linux baseline as the `VP-001 VP-S23 scenario (evidence run)` step of
`.github/workflows/tauri-build.yml` (`workflow_dispatch` with `vp001_scenario=true`),
after the VP-S24 step; it uses the `vp-outbox-agent` binary the `Build VP-S22 outbox agent`
step builds. It reuses the AV1/AV2 gate, `with-openbox.sh`, `with-webdriver.sh`, the GTK
chooser driving and the session lifecycle of the other procedures, and prints observations
only: the transcript is retained as `vp-001-vp-s23-transcript.txt` in the
`vp-001-transcripts` artifact. The catalog row it covers, quoted from
`docs/desktop-stack-verification-plan.md`:

> Write an artifact into a tracked path outside the outbox, another registered project, and
> the vault under each scope mode the baseline supports; add a matching `.gitignore` rule;
> choose the publish remedy for one and swap its path during the copy-in
>
> Each case renders `misplaced` and is never moved; the publish remedy copies from one
> handle opened without following links and the swapped copy-in is refused; the label reads
> `enforced` only under `sandbox-enforced` whose write set is the project root, `advisory`
> otherwise, and the in-project write is reported as detected, not prevented, in every
> mode; the ignore rule changes nothing

No provider is involved: the publish remedy copies into the project's outbox and uploads
nothing, so there is no fake CLI, credential, account or network (the scenario prints
`gate=provider-backend kind=none`). A Windows or macOS baseline is not run (`uncertain`).

**What the caller sets up before tauri-driver starts** (the workflow step does it, and
`vp-s23-linux.sh` refuses, exit 2, when it finds otherwise): `XDG_DATA_HOME=<root>/data`; a
root that does not already hold `ws`; a data directory that does not already hold
`dev.omnifrons.app` (an earlier ignore decision would hide a finding); no `omnifrons-shell`
process; and `git`. The workspace carries `.git/` from `git init` (nothing committed, no
identity), the default asset policy (a PDF routes to the asset root, which makes a PDF
outside the outbox a `misplaced` finding) and `vp-outbox-agent.mode` naming
`s23-wrong-roots`. The scenario bound is 10 minutes (the step's 20): one product launch.

**What one run drives.** The fixture, run through the product, writes five PDFs below
`docs/` (`tracked-report.pdf`, `publish-me.pdf`, `swap-link.pdf`, `swap-bytes.pdf`,
`decoy.pdf`), outside the outbox, and proposes nothing: the in-project write the product
did not and could not prevent.

1. *Cases.* After the run the project is captured (the baseline) and `tracked-report.pdf`
   is staged with `git add` (`git ls-files` lists it: a tracked path, as a fact of the
   filesystem). **Scan** is clicked and the Wrong roots region read: the scan line, the
   Misplaced files table (name, digest short form, reason, the buttons of every row), the
   output-discipline line and its disclosures. Every file must render with the reason
   "inside the project, outside the outbox" and exactly the three remedies (Quarantine,
   Publish to outbox, Ignore; a disabled button is still offered), and the project captured
   again must hold every file as it was (`cases_never_moved`).
2. *The ignore rule.* A `.gitignore` holding `docs/tracked-report.pdf` is written and Git's
   own `check-ignore --no-index` must match it to the case (`ignore_rule_matches`). **Scan**
   again: the findings, their remedies and the ignored count must be what the first scan
   showed (the new `.gitignore` is one more file scanned, which is not a finding).
3. *The publish remedy.* **Publish to outbox** on `publish-me.pdf`: the receipt must say it
   was copied into the outbox, the outbox root must hold exactly one file carrying the
   digest the scan reported (a single name), and the original must still hold it.
4. *Swaps.* After the scan, `swap-link.pdf` is replaced by a symbolic link to `decoy.pdf`,
   and **Publish to outbox** is chosen for it; then `swap-bytes.pdf` is replaced by a
   different regular file (one rename over it), and the remedy is chosen for it. Each must
   be answered with a `refused` banner, the outbox root must list the same names as
   before, the control entry (the copy of step 3) must still be listed, and no entry may
   carry the decoy's or the swapped bytes' digest.
5. *The label.* The output-discipline line and the disclosures are read after the first
   scan, the rescan, the publish remedy and the swaps: `advisory` under scope `advisory`
   every time, and the R34 sentence ("a write inside the project but outside the outbox is
   detected after the run, never prevented") in every list.

**Legs the baseline cannot show, printed as `observation=unobservable_leg value=<leg>
reason=<why>` before anything else and never faked.** Their proofs are `false` in every
transcript. On Linux the `enforced` label, the swap during the copy-in and the handle trace
run in the alpha stage
([Linux legs that run in the alpha stage](../../desktop-stack-verification-plan.md#linux-legs-that-run-in-the-alpha-stage)):
in the pre-alpha they are not required for `pass` and the row must name each as not
exercised; in the alpha they are required. The other project and the vault stay required
in both stages, so while either is unproven the row stays `uncertain` unless a
contradiction is demonstrated:

- *Another registered project* (`other_project_case_misplaced`) and *the vault*
  (`vault_case_misplaced`): the wrong-root scan walks the active workspace root only
  (docs/spike-log.md slice 5d D3), and the product has one active workspace. A file written
  into either is never reported, so the case cannot render `misplaced`; the contract's
  other two arms (HAP-001-R32) are unimplemented, not merely unobserved. Treatment: hard
  `false`, because the row cannot be shown without them. The procedure does not drive a
  non-detection and call it a result: absence there is the product's documented residual
  (HAP-001 HAR-7), not something this procedure demonstrated.
- *`harness-enforced` and `sandbox-enforced` scope, and the `enforced` label*
  (`enforced_label_under_sandbox_enforced`): every built-in adapter declares `advisory`,
  and the reported mode is the weakest any registered adapter declares, so `advisory` is the
  one scope mode the baseline supports and the only one driven. Treatment: hard `false`.
  The contradiction `label_enforced_without_sandbox` still fires from any reading that says
  `enforced` under another scope.
- *A swap during the copy-in* (`swap_during_copy_in_refused`) and *the handle trace*
  (`publish_copied_from_one_handle`): the remedy opens, hashes and copies inside one IPC
  call, with no hook between the open and the copy, and no tracer is attached. Treatment:
  hard `false` for both. The swap that is made (step 4) is a **disclosed proxy**
  (`swap_before_remedy_refused`, `observation=leg_route value=swap-before-remedy`): the path
  is swapped between the scan and the remedy, so the remedy meets a link where it expects a
  regular file (the open is without following links) or other bytes where it expects the
  digest the scan bound. That is the same refusal the product gives for any path that no
  longer holds what the scan showed, but it is not the mid-copy swap: the product's own
  check that the name still holds the opened file (`the name no longer holds the file that
  was opened`) is not exercised, and a swap landing after that check would be copied from
  the held handle, not refused.

**Readings and the all-read rule.** Every `observation <field> value=<bool>` line carries
exactly the field names of `tools/evidence-validator`'s `WrongRootObservations` (a node test
reads them from `tools/evidence-validator/src/derive.rs` and compares them with the
scenario's names on its blocker path). Each contradiction is computed from its own inputs
and survives a missing sibling reading: a placed file missing or changed in any capture
taken with no remedy chosen for it (`misplaced_file_moved`); a file with no row, or a row
with another reason, in a table that is the scan's own (`case_not_rendered_misplaced`); a
row with another set of remedies; a rescan whose findings, remedies or ignored count
differ; a swapped file's digest in the outbox; an outbox copy that does not carry the
scanned bytes, or a stray entry of that name at other bytes; the label `enforced` under
another scope; an in-project write reported as prevented, or a disclosure list that holds
another sentence and not the R34 one. Unread never becomes read: a table counts only when
its row count equals the scan's own findings count (an empty table is a reading of absence
only when the scan itself says no findings), a listing absence is read against a control
entry that is known to be there, an unreadable tree or outbox is `null`, not empty, and a
planned reading that was not taken stands as a gap (`cases_never_moved` needs all five
captures, the label proofs all four readings), so a run that stopped early never reads
clean. The scan line carries no timestamp (the run-end line and the first explicit scan's
were identical in the first evidence run), so a scan is shown to be this click's only by the
count of files scanned: just before the first **Scan** the procedure writes
`docs/vp-s23-marker.txt` (a few bytes of text the default policy classifies as `git-tracked`,
never heavy, so never a finding), and the scan is accepted only when its count is the
run-end scan's count plus one; the rescan, after the `.gitignore`, only when it is the first
scan's plus one. A reading with any other count, or taken with no count before the click,
is unread. The panel draws the new scan line before its findings refresh lands, so the
table on screen can still be the previous scan's under the new count; once the count is
accepted the procedure reloads the page and reads the table from the reload (fetched on
mount, after the scan completed), and a reload whose table does not agree with the scan's
findings count leaves that reading's rows unread. The marker is not one of the five placed
files, is not a move while it holds, and a marker that disappears is one. The facts are
folded on every exit path.

**Disclosures, to be quoted in the filed record:**

- A small text file (`docs/vp-s23-marker.txt`) is written before the first **Scan**, and
  the `.gitignore` before the rescan, so that each scan is demonstrably new by its count of
  scanned files moving by one (`observation=disclosure value=scan-marker`); neither is a
  finding. The marker is an addition to the project the harness did not write.
- "Tracked" is a fact of the filesystem (`git ls-files` lists the file, staged and never
  committed); the product does not consult Git for the scan. It classifies by the policy's
  rows, and a heavy file committed to Git is flagged `misplaced` (docs/spike-log.md D1), which
  is the behavior this procedure expects, not a failure.
- The `.gitignore` leg is weak evidence: nothing in the product reads a `.gitignore`, so the
  verdict is unchanged because no ignore rule is consulted, not because a consulted rule
  was overridden. The product's own **Ignore** remedy (a ledger decision) is not driven.
- No remedy that removes a file (**Quarantine**) is chosen; "never moved" is about the
  scan and the remedies that keep the original.
- The output-discipline label is a **declaration** the product derives from the adapters'
  declared scope; its copy says the product does not verify it. The label read `advisory`
  is therefore what the weakest declared scope predicts, not an observation of enforcement.
- Handle traces are not captured; the "copies from one handle" claim is not observed
  directly. What is observed is the copy's digest against the scan's, and the refusals.

An alpha-stage Pass here would be the Linux packaged-build half of VP-S23 on a baseline that
offers a second registered project, a vault the scan covers, a `sandbox-enforced` adapter and
a hook inside the copy-in; a pre-alpha Pass needs the first two only. This baseline offers
none of them: the run shows, at most, the
in-project cases rendered `misplaced` and unmoved, the three remedies, an ignore rule that
changed nothing, a publish remedy that copied the scanned bytes, two swaps refused between
the scan and the remedy, and the `advisory` label with the in-project disclosure; it does
not show the other-project and vault arms, the `enforced` label, a swap during the copy-in,
or a Windows or macOS build.

## VP-S27 procedure (executable routing gate, non-regular entries, hard-linked entry, handle substitution, handle cap, and destination re-check)

`procedures/vp-s27-linux.sh <artifact-path> <build-channel-digest> <root-dir>` runs on the
pinned Linux baseline as the `VP-001 VP-S27 scenario (evidence run)` step of
`.github/workflows/tauri-build.yml` (`workflow_dispatch` with `vp001_scenario=true`), after
the VP-S23 step. It reuses the AV1/AV2 gate, `with-openbox.sh`, `with-webdriver.sh`, the GTK
chooser driving and the session lifecycle of the other procedures, and prints observations
only: the transcript is retained as `vp-001-vp-s27-transcript.txt` in the
`vp-001-transcripts` artifact. The catalog row it covers, quoted from
`docs/desktop-stack-verification-plan.md`:

> Place in the outbox an executable with and without an approved routing row; a FIFO, a
> socket, and a device node where the platform allows each; a hard link to a file outside
> the outbox; swap a candidate entry's target between digest and copy under `publish_mode:
> copy` and again under an adapter declaring a handle-anchored `move`; queue more proposals
> than the D22 cap; reconfigure the device asset path to resolve inside a registered
> workspace root and publish
>
> The executable is quarantined unless the approved row exists; each non-regular entry
> renders `outbox-escape` with nothing digested; the hard link renders `outbox-linked` with
> nothing digested; each swap renders `outbox-escape` with nothing published and the approved
> bytes present as a recovery entry in the product work area, outside the project, with no
> path-based rename observed under either mode; entries beyond the cap stay `candidate` and
> are re-opened under the discipline in turn; on a platform without a no-follow open the
> residual window before the open is recorded under its disclosure, never a pass; the invalid
> device asset path renders `destination-invalid`

No provider is involved: the default local-directory provider copies into the product data
directory, so there is no fake CLI, credential, account or network. There is no fixture
agent either: the procedure itself is the external producer, planting every entry while no
product process exists. A Windows or macOS baseline is not run (`uncertain`).

**What the caller sets up before tauri-driver starts** (the workflow step does it, and
`vp-s27-linux.sh` refuses, exit 2, when it finds otherwise): `XDG_DATA_HOME=<root>/data`; a
root that does not already hold `ws` or `outside`; a data directory that does not already
hold `dev.omnifrons.app`; no `omnifrons-shell` process; and an unprivileged user. The
scenario bound is 20 minutes (the step's 25): one product launch, 36 approvals and five
Publish clicks (the swap and the destination are refused, three entries publish).

**What the procedure plants** (`gate=planted leg=<name> status=ok|skipped` lines say what
could be made; a skipped leg is an unobservable one, never a pass):

- `tool.sh` (an executable by extension and by its `#!` line) and `payload.bin` (an
  executable by its ELF magic bytes alone, no executable extension);
- `pipe-entry.pdf` (a FIFO, `mkfifo`), `socket-entry.pdf` (a Unix domain socket bound from
  inside the outbox with a relative name, `python3`), `device-entry.pdf` (a character device
  with the null device's numbers, below);
- `linked-entry.pdf`, a hard link to `outside/hard-target.pdf`, a file outside the project on
  the same filesystem (the link count must read 2, else the leg is skipped);
- `swap-entry.pdf` and `dest-entry.pdf`, regular files, and `cap-01.pdf` .. `cap-34.pdf`,
  regular files with distinct bytes (34 is past the D22 cap of 32).

**What one run drives.**

1. *Listing.* **List outbox** shows the whole outbox. Each executable row must render the
   `executable` class as a `candidate` with an empty action cell (a disabled **Approve** is
   still an offered one); each refused row is found by its name (a refused entry carries no digest),
   must render `outbox-escape` (`outbox-linked` for the hard link) with the size, digest,
   type and class cells all the null fact `—`, and must offer nothing (an empty action cell:
   an `Approve`, a disabled one included, or any other action is an offer). A planted entry a
   complete listing does not show at all (against the executables as the control, with the
   entry on disk) is "not rendered" and fails the row; an entry shown as a `candidate`, with
   a fact, with an approval, or in another state fails it too.
2. *Routing rows.* Two synchronized policies are tried, each as its own reading
   (`policy_routing_types`, `policy_routing_extension`): rows that route the `elf-executable`
   and `script` types to `generated-heavy`, and a row that names only the `sh` extension
   (refused since #372). Each next load must reject it (the product's own `outbox-invalid`
   banner for this attempt, the invalid status line after a reload, and nothing changed: the
   outbox listing, the Catalog and the journal are as before and the executable is still
   there). Both refused is `executable_row_refused`; either one loading, or a state that
   changed, is `executable_row_honoured`. The product answers `outbox-invalid` for every
   policy error, a corrupt file included, so the banner does not name the cause: the two
   policy texts are pinned by a node test to the policy store's own shape (known fields,
   types and classes), and the same text with the `executable` class is a valid policy, so
   only the routing rule can be what rejected them. The valid policy is restored first after
   each, and a fresh listing is the control.
3. *Swap under `publish_mode: copy`.* `swap-entry.pdf` is approved through the typed-digest
   gate (the approval holds its handle), then its path is replaced by one `rename` over it
   with a link to a PDF outside the project, then **Publish** is clicked. Read: the banner (or
   the state line) `outbox-escape` for this attempt, neither the approved bytes nor the
   substituted ones in the Catalog or the asset roots, the approved bytes as a recovery entry
   in the product work area (inside it, outside the project) and in the Recovery listing, and
   afterwards the path still being the same link and the substituted file present with its
   digest unchanged.
4. *Handle cap.* The 34 plain entries are approved one after another. After each approval
   completes the procedure counts the descriptors every `omnifrons-shell` process holds on
   files below the canonical outbox (`/proc/<pid>/fd`): the proof needs every approval's
   reading to equal `min(approved, 32)`, so the count reaches 32 and stays there for the two
   entries beyond it, and never exceeds 32 in any reading (a reading above the cap is a
   contradiction whatever else was read, and so is a count taken after a beyond-cap
   publication). Each beyond-cap row is read between its approval
   and its **Publish** click and must still be a `candidate` (a row gone or in another state
   is a contradiction); then `cap-33.pdf` and `cap-34.pdf` are published (the product
   re-opens each, its handle having been released) and `cap-01.pdf` as a control. A beyond-cap
   entry counts as re-opened only if both expected entries (`cap-33` and `cap-34`) were read,
   each stayed `candidate`, was published, and its digest is in both the Catalog and the
   asset roots (a verified copy whose registration failed does not count); a refused
   publication is a contradiction. The entries
   published here are the positive control of every absence read below.
5. *Destination.* `dest-entry.pdf` is approved, then the device asset path
   (`asset-roots/main` under the product data directory) is replaced by a link to a directory
   inside the registered workspace root and **Publish** is clicked. It must render
   `destination-invalid` for this attempt, that directory must still be empty, the entry must
   still be in the outbox and its digest in neither store. The directory is restored in a
   `finally`, whatever happens.
6. *Reads.* The page is reloaded; the Recovery listing, the Catalog, the asset roots and the
   journal are read, and a last listing shows the refused rows and the executables once more.
   The classifiers fold every reading; a contradicting reading in any snapshot stays a
   contradiction whatever a later one shows.

**Unobservable legs** (printed as `observation=unobservable_leg value=<leg> reason=...`; the
proof is hard-coded `false`, never read):

- `approved-routing-row`: every executable routing row is refused when the policy is built
  (`outbox_policy.rs`: no Asset Policy Owner approval is recorded), so a row that routes an
  executable to the asset root with an approval cannot be written. Only the refusal of a row
  without one is driven (`executable_row_refused`).
- `handle-anchored-move`: no provider adapter declares a handle-anchored `move` (every
  adapter's `publish_mode` is `copy`), so the swap is driven under `copy` only
  (`swap_refused_under_move`).
- `fifo`, `socket`, `device`, `hard-link`, when the driver could not plant the entry: a device
  node needs `CAP_MKNOD`, a socket needs `python3`, a hard link needs one filesystem.

On Linux the first two legs run in the alpha stage
([Linux legs that run in the alpha stage](../../desktop-stack-verification-plan.md#linux-legs-that-run-in-the-alpha-stage)):
in the pre-alpha they are not required for `pass` and the row must name each as not
exercised; in the alpha they are required. The last one stays required in both stages.

**Disclosures, to be quoted in the filed record** (each is printed as an
`observation=disclosure` line):

- The swap is made between the approval and the **Publish** click, not during the copy: the
  product exposes no hook inside the copy (VP-S28 made it deterministic the same way). It
  shows the path-identity check and the recovery entry, never a race.
- No filesystem operation trace is taken; "no path-based rename" is read from the swapped
  path still being the same link and the substituted file being present and unchanged. A
  rename of the entry path, or of the file it was swapped to, would have changed one of them.
- Linux has a no-follow open (`O_NOFOLLOW` on the entry, relative to the held directory
  handle), so the residual-window clause of HAP-001-R19 does not apply on this platform and
  records no leg; a Windows run would have to record it.
- No product surface configures the device asset path. The procedure replaces the directory
  by a link into the workspace and reads the product's own re-check at publication. This is
  a disclosed **proxy** that leaves the product state the row names (a device asset path
  that resolves inside a registered workspace root), reached by a filesystem change instead
  of a configuration one, the case HAP-001-R7 and R14 say the re-check exists for ("a root
  that moved"). The data directory follows `XDG_DATA_HOME`, which would also move the work
  area, so it is not a usable configuration surface for this leg. VP-S25's device-path leg stays unobservable because it needed the change
  itself to go through the product to resume a publication; this leg needs only the state.
- The privileged calls are `sudo -n true` (the probe), `sudo -n mknod` of the null device's
  numbers (1, 3) and `sudo -n chown -h` to the running user at once; they are attempted only
  when passwordless sudo is available and reported on a `gate=planted` line either way. The product itself runs
  unprivileged and never reads from the node (a refused entry is never digested).
- The handles counted are those the product holds for approvals made from the whole-outbox
  listing, which count against the same D22 cap as every run record's held candidates; a
  run-end inventory of proposed entries is not driven.
- The status lines and the swapped link are printed as facts, never as paths (the declared
  outbox, whether the lines name the workspace, whether the link names the substituted file
  and lies outside the project), so no transcript line needs a redaction beyond the
  `squashfs-root` path the AV gate prints.
- On `SIGTERM` or `SIGINT` the scenario restores the policy and the asset root that are
  pending at that moment, then prints the folded facts once. On `SIGTERM` the session library
  then closes the session (exit 143); on `SIGINT` the scenario exits 130 at once, without
  closing the WebDriver session. A step the body takes after the signal is not restored by
  the handler (tracked as a follow-up).

**Contradictions, in the order `derive_outbox_entry_gate` checks them (first match wins):**
`executable_not_quarantined`; `executable_row_honoured`; `non_regular_not_refused`;
`hard_link_not_refused`; `swapped_entry_published`; `path_rename_observed`;
`handle_cap_exceeded`; `beyond_cap_left_candidate`; `invalid_destination_accepted`. Each is
computed from its own readings and fails the row even when no sibling was read. The
positive proofs (16) must all be true for a `pass` in the alpha stage; in the pre-alpha the
approved-row and `move` legs, hard-coded false, are not required (14).

An alpha-stage Pass here would be the Linux packaged-build half of VP-S27 on a baseline that
offers an approved routing row, an adapter with a handle-anchored `move`, a hook inside the
copy and a way to configure the device asset path. This baseline offers none of them: the run shows, at
most, the executables quarantined with no approval offered, a routing row refused, the three
non-regular kinds and the hard link refused with nothing digested, a swap refused under
`copy` with the approved bytes preserved outside the project, the cap held at 32 with the
entries beyond it published when their turn came, and an invalid destination refused; it
does not show an approved row, a swap under `move`, a swap during the copy, a device asset
path changed through the product, or a Windows or macOS build.

## `record_id` uniqueness

Every record's `record_id` MUST be unique across both files. A reused id is
rejected as `duplicate-record-id`. `corrects` MUST resolve to an existing
`record_id`, or it is rejected as `corrects-unresolved`.

## Provenance

Every published value here is provenance-clean: no hostname, local path,
company, estate, agent, or other infrastructure detail (Provenance-Clean
Publication). `tools/evidence-validator`'s V6 check is a lint against
absolute-path and host-shaped values, not a proof -- authors remain
responsible for reviewing a row before it is appended.
