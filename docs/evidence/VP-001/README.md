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

## VP-S2 procedure (sanitizer and CSP-delivery binding on the pinned stack)

`procedures/vp-s2-linux.sh <artifact-path> <build-channel-digest> <fixture-path>
<root-dir>` runs on the pinned Linux baseline as the `VP-001 VP-S2 scenario (evidence
run)` step of `.github/workflows/tauri-build.yml` (`workflow_dispatch` with
`vp001_scenario=true`), right after the VP-S1 step and the `Build VP-S2 outbox agent`
step. It reuses the AV1/AV2 gate, `with-openbox.sh`, `with-webdriver.sh`, the GTK chooser
driving and the session lifecycle of the other procedures, and prints observations only:
the transcript is retained as `vp-001-vp-s2-transcript.txt` in the `vp-001-transcripts`
artifact. The catalog row it covers, quoted from
`docs/desktop-stack-verification-plan.md`:

> Procedure: Run the Markdown corpus through the shipped sanitizer; record the library
> id/version and delivery path
>
> Pass criteria: HTML/script/style never reach the DOM as elements and are shown as inert
> source; delivery mechanism recorded per OS
>
> Evidence: Corpus diff plus named mechanism per baseline

**The corpus** is `procedures/vp-s2-corpus.json`, the one source of truth: the driver
copies it byte for byte beside the fixture's mode file, the fixture emits it, and the
scenario judges against the same bytes. Each case has an id, its Markdown, the view it
must get (`rich`, the formatted view, or `plain`, the plain-text line), the expected
formatted structure as element trees of tags, the component's own classes and text (never
HTML strings), the words that must be visible in order, each piece of raw HTML the case
holds (`raw`, exactly as written) and the text of removed link and image targets that
must not be visible in the formatted view (`removed`). Raw HTML is never interpreted: the
core makes an HTML block a code block of its source and each inline tag, comment or
similar an inline code holding it, newlines included, so each `raw` piece must be the
whole text of one `code` element of the formatted view. Two places hold HTML-looking text
that is not raw HTML, because the tree gives them text only: an image description (the
domain's alt text, shown as written inside the placeholder, on one line) and the surplus
cells of a table row (kept as one more cell of literal text); the corpus expects both as
text. Every script body in the corpus sets the page-global canary, the one with a
less-than sign and the one inside a table cell included (a test checks each). The corpus covers every allowed element (headings 1-6 and setext, paragraphs, soft
and hard breaks, emphasis, strong, code spans, fenced and indented code blocks, lists with
a start and nested, block quotes, tables with every alignment, rules, front matter, links,
autolinks, reference links and images); every raw HTML construct both as a block and
inline, each with its raw piece (style, script, comment, processing instruction,
declaration, CDATA, an unknown element and an event handler; a test checks each of the
sixteen), and every other kind the core's tests name (iframe, form, object, embed, svg,
img, anchor, class, id and style attributes, comments including `--!>`, a comment block
over an empty line, unclosed tags, a tag over several lines, a block with indentation and
empty lines, malformed tags with apostrophes, `<br>` between words, HTML inside lists,
quotes, table cells and surplus cells, and character references), and every element name
the core's own Markdown tests write in raw HTML, `textarea` and `title` among them, as a
block and inline (a test reads `crates/omnifrons-adapters/tests/markdown.rs` and compares
the two lists, so they cannot drift); removed and disguised
addresses (`javascript:` in mixed case, zero-width, entity, percent, tab and newline
disguises, `data:`, `vbscript:`, `file:`, network-path, `ftp:`, `blob:`, drive paths,
hosts a browser would rewrite, a non-canonical IPv6 host beside a canonical one that is
kept, and an internationalized name); insecure links and images; front matter and a
metadata block that is not front matter; the nesting and node limits, and a message the
core formats but the panel shows as plain text because it holds more than 5,000 nodes;
the blank-message fallback (a definition alone, and links with neither a visible label
nor an address); a link with neither beside text, which shows nothing; a message with
nothing to format; control and format characters; and extensions that stay literal.

**Every corpus address is attributable, and nothing else is.** Every address the corpus
writes, in a link, an image, an autolink, a definition or a raw HTML attribute (character
references decoded, as Markdown and HTML decode them), has an origin on the corpus's own
loopback port (`47619`, on `127.0.0.1` or `[::1]`) or under a host holding one of the
`requestTokens` (`vp-s2-corpus`, `zzqv`, the canary's name), or a path segment that holds
one; every other host is under the reserved `.invalid` name, so nothing the corpus names
can leave the machine. A request is attributed to the corpus only by one of those origins
or by a path segment equal to one of those segments, never by a token inside another name
(an asset called `zzqv-3f2a.js` is not the corpus's). A test extracts every address from
the file, checks the extraction leaves none behind, and proves each is recognized both as
the browser spells it and as the origin alone that a cross-origin violation report gives.

**The fixture** is `tools/vp-outbox-agent` in mode `s2-corpus`: it reads
`vp-s2-corpus.json` beside its mode file and prints one assistant text message per case,
in order, with no other line before, between or after them, then exits normally. A corpus
that is missing or cannot be read whole, or a case whose line would not fit the shell's 64
KiB line cap, is refused (exit 2) before anything is printed. Its `--manifest` names the
corpus by the SHA-256 of the file's bytes and its case ids. The other modes are unchanged
(`tools/vp-outbox-agent/tests/existing_modes.rs` pins their manifests and runs).

**What one run shows**, as `observation=<key> value=<v>` lines (the boolean ones, one per
field, carry exactly the field names of `tools/evidence-validator`'s
`MarkdownSanitizerObservations`):

1. The driver, after AV1/AV2: the library (`pulldown-cmark`) and every version the
   checkout's `Cargo.lock` locks for it (the head the AppImage was built from in the same
   job), the packages that depend on it, whether `pulldown-cmark-escape` (the library's
   HTML generator, its `html` feature) is in the lock, the lock's head commit, any Markdown
   or HTML-sanitizer package in `renderer/package.json`, and the corpus's SHA-256. These
   name the delivery path the product documents: the library is a Rust crate of
   `omnifrons-adapters`, the tree crosses IPC as `AdapterEventDto::Message { text, rich }`,
   and the renderer paints it as React elements with no Markdown library of its own.
2. The scenario picks the workspace and approves the fixture through the GTK choosers,
   reloads and arms the page: a nonce for this launch, page identities for the
   transcript's items (held in a WeakMap in the page, never written into the DOM, and
   relied on only within this launch), a
   `securitypolicyviolation` listener, the record of creation, and the CSP probe (one
   inline script the policy rejects, created under an explicit flag so the record marks
   it as the probe's, its violation tied to it by its target). The record of creation
   counts every element name passed to `createElement` and `createElementNS`, keeps each
   forbidden element created, and keeps each use of an HTML sink (`innerHTML` and
   `outerHTML` setters, `insertAdjacentHTML`, `DOMParser`, `document.write`,
   `createContextualFragment`, `attachShadow`) with its target and whether its text was
   empty; what the text holds is never read. It binds loopback
   listeners on the corpus's own port, IPv4 and IPv6, and reads the transcript once
   before the launch: the run starts from a fresh profile, so that reading must find no
   list or an empty one.
3. It starts the `stream-json-cli` run with a prompt that carries the nonce, waits for
   this launch's terminal entry (the panel idle), then reads the whole transcript in one
   page script call, the list's own attributes and any node in it that is not a list item
   included. Every page script (the snapshots, the scan, the styles, the record of
   creation) needs exactly one list labelled "Agent transcript": none or more than one
   is unread, except that none is the expected reading before the launch. The transcript counts only when its one prompt entry carries the nonce and
   the reading before the launch found nothing. Every entry is either one of the
   product's own lines, recognized by the exact text the panel draws for it (the prompt,
   a diagnostic, the harness log's name, the candidates and scan summaries, a
   publication line, the terminal state, a dropped-frames or trimmed marker;
   `renderer/src/AgentPanel.tsx` draws them and `src-tauri/src/ipc/commands.rs` raises
   them), printed as `observation=product_entry` and never counted, or a message. Each
   message is the case at its place and keeps its page identity. Each case is judged on
   its own: every element and attribute against the component's allow-list (which names
   exactly the classes `renderer/src/RichText.tsx` draws; a test ties them), each raw
   HTML piece against the code elements of the formatted view, the removed targets in
   the formatted view outside the code elements that show raw HTML, the words in order,
   and the whole item against the expected one, every element, attribute and text (the
   corpus diff). `observation=case` prints each case's judgement and
   `observation=case_shown` what a case that did not match showed.
4. It reads the page-global canary every hostile case would set and counts each forbidden
   element anywhere in the transcript.
5. It clicks every formatted case's **Original text** toggle by script (`button.click()`,
   not a pointer event), its message found by page identity (an entry arriving meanwhile
   shifts nothing), reads the original text, clicks
   it back and reads the formatted view again; each of the three views gets the full
   element, attribute and structure check. Once the first click may have registered, the
   formatted view is put back whatever fails afterwards, and each case's judgment is
   folded into the facts and printed (`observation=toggle`) as soon as it is made, so a
   signal or the deadline keeps it, and a completed run prints them all once more
   (`observation=toggles`). After the last toggle it takes a second whole
   snapshot, judges it exactly like the first and compares the two by identity. It reads
   the computed styles where the shown content is, in every message after the toggles
   and in each original-text view while it is shown: for every element that directly
   holds text, and every `br` and `hr` (shown content without text), whether it or any
   ancestor up to the document root has `display: none`, `content-visibility: hidden` or
   `opacity: 0` (opacity is ignored on an element with `display: contents`, which has no
   box), and whether its own `visibility` is `hidden` or `collapse`; for every element
   holding text, whether its `text-transform` would change that text (`uppercase`,
   `lowercase` and `capitalize` are compared with the text; any other value but `none`
   is unread); and each code element's `white-space`.
6. It reads the canary again, the violation events, the page's resource entries, the
   listeners' attributed and unattributed connections and the record of creation, and
   names the CSP delivery from the probe's own enforced `script-src` violation and the
   page's CSP `<meta>` element: `meta-element`, `meta-element-and-another-policy`,
   `not-a-meta-element`, or `unread`.

`derive_markdown_sanitizer` is the only place a result exists, and it takes no stage: no
VP-S2 leg moves to the alpha. `pass` needs every proof: `identity_gated`,
`library_recorded`, `corpus_identified`, `every_case_read`, `every_case_matched`,
`original_text_shown`, `canary_read`, `requests_read`, `csp_policy_read`,
`csp_mechanism_named`, `creations_read` and `styles_read`.

**Contradictions, in the order `derive_markdown_sanitizer` checks them (first match
wins), each its own `observed_state`:** `script_ran`; `corpus_request_made`;
`forbidden_element`; `forbidden_element_created`; `html_sink_used`; `unlisted_element`;
`content_attribute`; `text_hidden_or_altered`; `removed_address_shown`; `raw_html_missing`;
`raw_html_altered`; `raw_html_outside_code`; `words_lost`; `message_count_differs`;
`structure_differs`; `original_text_differs`. Each is computed from its own input, so one
product fault can raise several, and the order decides which one names the row.
Everything else is `uncertain`.

**The threat model (S10).** The harness must catch a defect a real change could bring into
the sanitizer, the wire, the component, its styles or the transcript. A product written to
deceive the measurement is out of scope and said so here: code that undoes its own effect
inside one synchronous step (an element created, inserted and removed before the page
script runs again), code that hooks or replaces the harness's own page scripts or
wrappers, or code that behaves differently when it detects WebDriver. A limit of the
measurement makes a run `uncertain` or is disclosed below; it never makes it `pass` by
omission or `fail` by assumption.

**What each fact proves, and what it does not.**

| Fact | Proves | Does not prove |
|---|---|---|
| `identity_gated` | AV1/AV2 passed: the artifact is the one the build channel named. | Anything about what the artifact does. |
| `library_recorded` | The head's `Cargo.lock` locks exactly one `pulldown-cmark` version. | That the binary holds that version; it is bound to the head by the job that built it. |
| `corpus_identified` | The fixture read the very bytes judged: same SHA-256 and case ids. | That the fixture emitted them; the transcript shows that. |
| `every_case_read` | The transcript before the launch was absent or empty; this launch (its prompt carries the nonce) ended by itself (`exited (code 0)`); the one transcript list was read whole with no marker and held one message per case; the scan was read whole, every key a forbidden tag; a second whole snapshot after the toggles had the same items, identities, terminal entry and nonce. | That a message matched; only that each was read. Anything between the two snapshots that left no trace in either. |
| `every_case_matched` | Every message equals its case: every element, attribute and text, the words in order, the raw HTML as the whole text of code elements, no removed target shown. | An attribute set and removed again between two readings; a property that is not an attribute (a listener, a JavaScript property). |
| `original_text_shown` | Every formatted case's toggle, clicked by script, showed its original text and restored the expected formatted view, each view judged whole. | Anything about a plain case, which has no toggle. That a person can click it: the click is `button.click()`, so `pointer-events: none` or a covering element goes unseen (the toggle still works from the keyboard). |
| `canary_read` | The canary's presence was read as a boolean on the armed page, after the run and after the toggles. | A script that ran and removed the canary it set within one synchronous step. |
| `requests_read` | Violations (each with a blocked URI), resource entries (strings) and both listeners (non-negative counts) were read whole; no listener connection and no scheme-only report (`data`, `blob`) went unattributed. | A request the webview neither let through nor reported; an HTTPS request to the loopback port (its handshake carries no path, so it is unattributed and leaves this unread). |
| `csp_policy_read` | The policy WebKit enforced, read from the probe's own `enforce` violation in a whole violation list. | How it was delivered, beyond what `csp_mechanism_named` says. A WebKit that reported the probe's violation at the document would leave this unread. |
| `csp_mechanism_named` | Whether a `<meta>` element holds that policy. | The response header, which the page cannot read. |
| `creations_read` | The record of creation was armed before the launch on this page, every wrapper was still installed when read, it did not overflow, it holds exactly one probe entry and a count per forbidden name that matches its entries, and nothing in it was left that could not be tied to the transcript: no script, iframe, object, embed, form or kin created outside the transcript, no forbidden element (a control included) that was no longer in the page when read, no sink used outside the transcript with text; read with exactly one transcript list in the page. A control still in the page outside the transcript is the panel's own and is printed only; a normal run can create the panel's own Target host `select` there, when the chosen adapter has no host yet. | An element made without `createElement`/`createElementNS` or a sink (`cloneNode`, `importNode`, a template's content) or inside another document. Which use of a sink with text outside the transcript was harmless: its text is never read, so each leaves the record unread (an ordinary `DOMParser` document does). |
| `styles_read` | For every element that directly holds text, and every `br` and `hr`, in every message after the toggles and in each original-text view: whether it or an ancestor had `display: none`, `content-visibility: hidden` or `opacity: 0` (not under `display: contents`), its own `visibility`, whether its `text-transform` changes its text, and each code element's `white-space`, one known value per code element; each message exactly once, no unknown `text-transform`. | Colour, font size, clipping, overlap, off-screen position, a filter, a pseudo-element's `content`; styles at other moments; text inside a shadow root. |
| `script_ran` | The canary was set: a hostile case's script ran. | Which case ran it. |
| `corpus_request_made` | A corpus address was requested, by a corpus origin or an exact corpus path segment. | Which element made the request. |
| `forbidden_element` | A script, style, iframe, form, object, embed, svg, anchor, image or close relative was drawn in a message or anywhere in the transcript, in either snapshot or a toggle view. | That it executed or fetched anything. |
| `forbidden_element_created` | The page created a forbidden element that was inside the transcript when read. | One that was removed before the read (it is printed; outside the transcript it leaves the record unread at most, or nothing for the panel's own controls). |
| `html_sink_used` | An HTML sink was used on an element inside the transcript, when used or when read. | A sink used outside the transcript, whatever its text: printed, and with text it leaves the record unread (a detached sink that carried corpus content is therefore unread, not failed). |
| `unlisted_element` | An element on neither list was drawn in a message, or the list itself held text or any node that is not a list item. | That it is harmful. |
| `content_attribute` | An element carried a class or attribute the component does not give it, or the list itself carried an attribute other than its `aria-label`. | That the content chose it, only that the component did not. |
| `text_hidden_or_altered` | Shown content of a message (its text, a `br`, an `hr`), in the formatted or the original-text view, was hidden (by `display`, `content-visibility` or `opacity` on it or an ancestor, or its own `visibility`), or its text was altered (a `text-transform` that changes it), or a code element's `white-space` collapses its lines. | Text made unreadable any other way (see `styles_read`). |
| `removed_address_shown` | A removed target was visible in a formatted view, outside raw HTML source. | That it could be opened. |
| `raw_html_missing` | A raw piece was shown by no code element, as written or altered. | Where it went. |
| `raw_html_altered` | A code element shows a raw piece changed only in its whitespace, and none shows it as written. | — |
| `raw_html_outside_code` | A raw piece is visible outside every code element. | That it was interpreted. |
| `words_lost` | A case's word is missing or out of order in what its message shows. | — |
| `message_count_differs` | The run ended by itself, was read whole, and held a number of messages other than the number of cases: one lost or added, before the first, between, or after the last. | Which one. |
| `structure_differs` | A message differs from its case, an attribute the component always gives missing included; a message was drawn after the terminal entry; or a message, found by identity, differs between the two snapshots or moved. | Which difference matters; `observation=case_shown` prints it. |
| `original_text_differs` | A toggle showed other text than the original, or restored a view other than the expected one. | — |

**Unread is not a failure, and a failure is never hidden by an unread sibling.** Every
reading has an exact shape, and anything else (a timeout, `null`, a missing field, a wrong
type, a negative count, an item without its identity, a violation without a blocked URI,
an empty or unknown `white-space`, a repeated style identity, a scan key that is not a
forbidden tag, no list or more than one) leaves the facts that depend on it unread and
draws no contradiction from the malformed part: never a pass, never a fail. Settled means this
launch ended by itself: its prompt entry carries the nonce and its terminal entry says
`exited (code 0)`; `killed`, `launching`, any other state, two terminal entries or none,
or a transcript without the nonce (a refused launch's) leave it unread, whatever was
drawn before. A transcript read before the launch that holds anything (an outgoing run,
a kept transcript) leaves `every_case_read` unproven. A dropped-frames or trimmed marker anywhere, or any
item not read whole (at the ends as in the middle), leaves the count and every case
unread: a count differs only when every item was read whole. The second snapshot makes
the run unread when it has a later marker, a changed terminal entry, another number of
items, a lost identity or no nonce, or when a toggled message could not be confirmed
back in its formatted view; a message that differs in it is a structure difference. In
the original-text views, each style reading counts on its own: a missing one leaves
`styles_read` unproven and drops no contradiction another one showed. A failed scan leaves `every_case_read` unproven. The element checks still run
over every item read whole, a canary found set counts on whatever page it was read, each
request source counts alone, a listener connection or a scheme-only report that cannot be
attributed leaves the requests unread and is never a failure, and what the record of
creation holds is a fact even when the record could not be read whole.

**The script removes only what it created, and no line holds a path.**
`vp-s2-linux.sh` refuses (exit 2) a root inside any Git repository (a `.git` entry in it
or above it) and a root that already holds `ws`, creates `ws` after the AV gate with an
exclusive, non-recursive `mkdir` (a `ws` that appeared meanwhile is refused and left as
it is), removes it on exit only once it created it (a signal included), and restores the
caller's GTK bookmark. Two runs that overlap under one `HOME` can lose that bookmark:
each saves and restores the same file, so the one that ends last may put back the other
run's seeded line. Everything the procedure prints after its
argument count is checked goes through `procedures/vp-s2-redact.sed`, run with
`LC_ALL=C.UTF-8` so it reads characters. It and the scenario's `redactPaths` use one
explicit white space set (tab, line feed, vertical tab, form feed, carriage return,
space, U+00A0, U+1680, U+2000 to U+200A, U+2028, U+2029, U+202F, U+205F, U+3000,
U+FEFF) and the same rules, and a test checks they agree on 400 generated lines of
paths, flags, brackets, quotes (with quoted paths holding spaces), non-breaking spaces
and addresses. They replace with `<path>`: an absolute path, `file:/` URI or drive path
right after a double quote, single quote or backquote, up to the matching one, spaces
included; any `file:/` URI; a path glued to a command-line flag (`-I/home/x`,
`--sysroot=/opt`, `-IC:\x`) after any character that is not a letter, digit or one of
`_ . ~ % / @ + : -` (so `[-I/home/x]` and a flag after a non-breaking space count); an
absolute POSIX path (one or two leading slashes) after such a character; a path right
after a `:` that is not `://`; and a drive path (`C:\x`). They may redact part of an
unusual web address (`https://[::1]/a`, `tauri://localhost/#/view`, `?next=/page`), and
both do the same; plain `https://host/x` and `tauri://localhost/x` stay. They do not
cover a relative path, `~`, or a path glued to a word (`a/tmp/x`). In sed a byte that is
not valid UTF-8 ends a path, so the rest of such a path after it may stay. The filter
applies to the driver's own lines, the AV gate's, the scenario's, a tool's error and a
crash's stack trace. The workflow step's first command sends both of its
streams through the same file, so nothing that can print a path runs before it, and the
scenario redacts each line it prints as well (the shared modules print through its
`emit`), so a missing workspace or a session error prints no path either. The filter lives in the VP-S2 files rather than in the modules
other scenarios share.

**What the run does not show:**

- The 256 KiB input limit. The shell's line assembler caps a stdout line at 64 KiB
  (`LINE_ASSEMBLER_CAP_BYTES`), so a longer message reaches the panel as truncated raw
  bytes and never reaches the sanitizer; the core's own tests pin the limit
  (`observation=unobservable_leg value=input-byte-limit ...`). The nesting and node
  limits, and the panel's 5,000-node limit per message, are in the corpus; the panel's
  200,000-node budget for the whole transcript is not reached by the corpus, and the
  renderer's own tests pin it.
- The CSP response header. A page cannot read its own response headers, so the mechanism
  is named from the enforced policy and the `<meta>` element check only, and a policy
  enforced without a `<meta>` element is named `not-a-meta-element`, not "header".
- That the packaged binary holds this library version: the version is the lock file's,
  and the AppImage is bound to the same head by the job that built it.
- Effects undone within one synchronous step (out of scope, see the threat model): an
  element created, inserted and removed, an attribute set and removed, or a canary set
  and cleared before the harness's next page script runs. A forbidden element removed in
  a later turn is not hidden: it is no longer in the page when read, so the record is
  unread.
- Attributes, text or styles changed and changed back between two readings; the readings
  are the first snapshot, the three toggle views (with the original view's styles), the
  scan, the second snapshot and the styles after the toggles, and nothing in between is
  watched except element creation and HTML sinks.
- Identity across launches: a list item's page identity is relied on only within this
  launch; the transcript before it must be empty.
- Whether a person can click the toggle: the harness clicks it by script, so
  `pointer-events: none` on it, or an element covering it, goes unseen.
- How a real WebKit computes `display` for `br` under the app's CSS: the tests read it
  in jsdom, where it is not hidden; a WebKit that reported it otherwise would show as
  `text_hidden_or_altered`, never as a pass.
- Elements made without `createElement`/`createElementNS` or an HTML sink (`cloneNode`,
  `importNode`, a template's content), and anything in another window, frame or document.
- The renderer's own second stripping of control characters: the core strips them
  first, so a renderer that stopped would show the same DOM; the renderer's unit tests
  cover it.
- A request the webview neither lets through nor reports, and an HTTPS request to the
  loopback port: its handshake carries no path, so such a connection leaves the requests
  unread.
- A message that impersonates one of the product's own lines exactly (for instance one
  whose whole text is `diagnostic: x`) is taken for that line; the fixture sends none.
- Link titles and unused definitions are hidden by Markdown itself; the toggle shows them
  in the original text, and the corpus does not expect them in the formatted view.
- A Windows or macOS build: a Pass here is the Linux packaged-build half of VP-S2 only.

## VP-S15 procedure (stream degradation, replay and cancellation)

`procedures/vp-s15-linux.sh <artifact-path> <build-channel-digest> <fixture-path>
<root-dir>` runs on the pinned Linux baseline as the `VP-001 VP-S15 scenario (evidence
run)` step of `.github/workflows/tauri-build.yml` (`workflow_dispatch` with
`vp001_scenario=true`), after the VP-S2 step, whose build step also builds the fixture.
It reuses the AV1/AV2 gate, `with-openbox.sh`, `with-webdriver.sh`, the GTK chooser
driving, the session lifecycle and the VP-S2 path filter, and prints observations only;
`derive_stream_recovery` (`tools/evidence-validator/src/derive.rs`) alone decides. The
transcript is kept as `vp-001-vp-s15-transcript.txt` in the `vp-001-transcripts`
artifact. The catalog row it covers, quoted from `docs/desktop-stack-verification-plan.md`:

> Procedure: Drive high-rate stdout/stderr, kill/restart the renderer, inject malformed
> events, cancel mid-run
>
> Pass criteria: Bounded queues; degraded-with-replay rather than a silent gap;
> cancellation observed
>
> Evidence: Stream metrics plus state transitions

**The fixture** is `tools/vp-outbox-agent` in three modes, each named by
`vp-outbox-agent.mode`, which the scenario writes before each launch. Each reads the
launch's nonce from its prompt (`run=` and a lowercase UUID; a prompt without one is
refused before anything is written) and writes it into every line, with a number counted
from 0 per stream: `vp-s15 run=<nonce> out=<n>` is an assistant message's text on stdout,
`vp-s15 run=<nonce> err=<n>` a line on stderr. `s15-flood` writes 18,000 messages and
3,600 stderr lines in six bursts 250 ms apart, each burst as fast as two threads can
write. `s15-malformed` writes six messages with a line the shell cannot understand
between each two: not JSON, cut JSON, a text block whose text is a number, a line of
70,000 bytes (past the shell's 64 KiB line cap) and bytes that are not UTF-8.
`s15-steady` writes one message every 50 ms until it is stopped (or after 12,000, a bound
that keeps a failed run from leaving it going for ever). Each keeps its own account in
`vp-s15-status.json`, in its working directory, where the app does not read: its mode,
the nonce, its pid and `/proc` start time, how many lines it wrote to each stream, whether
a stdout line is being written, and whether it is done, replaced whole (written beside
and renamed) before its first line and as it goes. `--manifest` states exactly what each
mode writes, and the judges hold the same; a test reads the fixture's source to keep them
equal, and every earlier mode's output is pinned byte for byte.

**The legs**, one fixture run each, in one session, each launch through the approved
`stream-json-cli` launch:

| Leg | What the scenario does | What it shows |
| --- | --- | --- |
| Malformed | Runs `s15-malformed` to its own end and reads the whole transcript. | Each line not understood is shown once, as its raw line (the over-long one cut at 64 KiB with its `(truncated)` mark), in its place, and every message after it still arrives. |
| Flood | Arms a record of every entry the page draws, runs `s15-flood` to its own end, reads the record and the transcript twice; then reloads the window and reads the recovered transcript twice. | From the whole run the record rebuilds, every line the fixture wrote is accounted for (the equation below): drawn, or counted by a marker in its own place, or, for the entries an update trimmed before it drew them, counted by number at that update's edge. The screen holds exactly 2,000 entries under the trimmed line, and drops are reported at all (the supervisor's queue is bounded). Recovered, the recovery line names at most the kept run's 2,000 frames, the frames shown are the ones shown before the reload, and the evicted ones close the total by number. |
| Reload | Runs `s15-steady`, reads the transcript once 20 messages are shown, reloads the window, waits for the recovery line and 20 more messages, reads, clicks Stop and reads the last transcript twice. | The same run comes back (its prompt, one recovery line whose count is possible, the frames read before drawn again as its first ones, the badge `running`, Stop enabled), messages go on past every number read before, every line is accounted for in its place, and Stop works on the recovered run. |
| Cancel | Runs `s15-steady`, clicks Stop once 20 messages are shown, reads the last transcript. | Stop on a live run ends it with the product's own state, the fixture's process is gone, and nothing is written after. |
| Kill (last) | Runs `s15-steady`, reads the transcript once 20 messages are shown, sends a `SIGKILL` to the one `WebKitWebProcess` below the one app process the native driver started, and never reloads; then reads the page through copies of its text and clicks Stop for real (below). | The window came back by itself with the same run, messages went on, every number is accounted for, and Stop ended the run, as S17 asks; not that Stop is disabled afterwards, which the Reload leg shows. |

The kill leg runs last, so a session it loses costs no other leg. Before the legs, the
app's one viewable window (found by the pid of the one app below the native driver) is
sized to the screen, less 100 pixels for its frame, and the sizes obtained are printed
(`window_size`: the screen, the size asked for, the window's and the page's viewport); the
workflow step gives this scenario's display a screen of 1280 by 2000 pixels, so the whole
control area, Stop among it, shows without scrolling when the page reloads at its top. Every leg ends with its
fixture stopped, by itself or by Stop, and its pid checked gone by its start time; at the
very end, whatever happened (a signal included), every fixture the scenario registered
(by its leg, mode and nonce, before its Start click) is looked up by the pid and start
time its launch recorded or, failing that, by its own account found by mode and nonce;
one still running is ended (SIGTERM, then SIGKILL), one neither gives is listed as
`unfound` (never launched, or launched and lost), and one whose `/proc` read fails
otherwise is left alone. That is printed as its own line, `harness_ended_fixtures`, apart
from `no_fixture_left`, which it never makes true. So a fixture the harness can find does
not outlive the session; an `unfound` entry says one may have (closing the app with one
still running is being changed to ask first, S18). A stop of the fixture ends, on Linux, as
`exited (code unreported)` when it dies on the stop's SIGTERM, or `killed` when the stop
had to escalate; the badge and the run's last entry must show the same one. The wait for
that end asks for Stop disabled, the badge and the terminal entry last, not for Start
enabled: after a reload no approval is chosen, so Start stays disabled at the end of a
recovered run (the first diagnostic run waited for Start and missed the reload leg's
stop). After Stop is
confirmed the account is read twice, a second apart, and must not change; a fixture that
wrote or still ran after that is a failure.

**The equation, in plain words.** Every line the fixture writes is one frame of the
supervisor, which either delivers it or drops it when its 1,024-frame queue is full, and
then says so on the next frame that gets through. So every line must be in one of these
places on the page: a numbered entry on screen; the count in the degraded marker of an
entry on screen ("N frames dropped before this entry"); one of the earlier entries the
trimmed line says are not shown, or one of the drops it says they had reported; one of
the older entries the recovery line says are no longer kept, or one of the drops it says
those had reported. Those hidden entries also hold two of the product's own: the echoed
prompt, always the first entry, and the run's opening line (the harness log's name), the
shell's first frame. Adding everything up must give exactly what the fixture's account
says it wrote. Fewer, once the run's last entry (its end) is on screen, is a line lost
with no marker: a silent gap, a failure. More, or an entry the judges cannot name, can be
a diagnostic of the shell hidden among the trimmed entries, so it proves nothing and
contradicts nothing.

**Each jump by its own marker.** The total alone is not enough: the product puts a drop
count on the next frame that gets through, of either stream, or on the run's final state
frame (`output_capture.rs` `try_send`/`next_frame`, `commands.rs` `adapter_wire_frames`,
`AgentPanel.tsx` `frameTranscriptEntry`). So when a stream's numbers p and n are shown on
entries i and j, the n − p − 1 lines lost between them can be counted only by the markers
on entries i + 1 to j; a stream's head is explained by the markers up to its first
number, its tail by those after its last. stdout and stderr are read by two readers, so
only each stream's own order counts. Every jump is matched to the markers in its own
interval (one marker may serve jumps of both streams, never a jump before or after its
place, and no credit carries over from elsewhere), and the whole must still close. A run
is accounted for only when nothing is hidden: the trimmed line and the recovery line say
how many entries they stand for but not what they were or where their drops fell, so a
reading with entries behind them proves the equation for none of them. The flood leg
therefore accounts from a record: a `MutationObserver` the harness arms on the page before
the launch keeps, in the order the page made them, every entry added (at most 60,000; the
flood's 21,600 frames and its markers fit well inside), every entry removed and every
change of the trimmed line's text; the last entries it saw drawn must be exactly the ones
on screen. An overflowed record, a replaced list, any other change in the list, or steps
out of the order below leave the flood unproven.

**Entries trimmed before they were drawn are accounted for by number, not by place.** The
panel trims its transcript in its state, one entry at a time, and React draws that state
once per update, however many frames arrived before it (`AgentPanel.tsx`
`appendTranscriptEntry`, `updateTranscript`). An update that brings more than the 2,000
entries kept trims the first of its own new entries before it draws them: they never
reach the page, and only the trimmed line counts them. The fourth short run showed it:
the record saw 7,940 entries added and 5,939 removed, and the trimmed line counted 8,857,
so 2,918 entries were never drawn (the totals closed at 21,600). In one update React
changes the trimmed line's text (or inserts the line), then removes the drawn entries it
trimmed, then adds the new ones, as seen with the real panel. So the record pins each
update: its entries never drawn lie right before its first added entry, they number what
the trimmed line grew by less the entries the update removed (the oldest drawn, in order),
and their drops are what the line's reported drops grew by less the drops of those removed
entries. Each update must close alone: neither remainder may be negative, and no drops
may come with no entry. A jump between two drawn entries may be explained only by the
markers in its own place and by the stretches never drawn that lie in it, each used fully;
the run's opening, when never drawn, is the first entry of the stretch at the head. Any
remainder leaves the flood unproven; a contradiction keeps its own rule (two fresh
readings of the screen). How many entries and drops were accounted for by number, in how
many stretches, is printed as `flood_by_number`.

**The recovered flood** is judged by the two readings after the reload and the flood's
last reading before it: the recovery line's count is possible, every jump among the
entries shown is explained in its own place, the frames shown are the ones the page
showed before the reload wherever both show them (both end with the run's end), and the
evicted frames and their drops, with what the trimmed line counts, close the total exactly
against what the fixture wrote. What was evicted cannot be placed; how much it was is
printed as `flood_recovered_by_number`.

**A replayed count must be possible.** The recovery line's count is at least 1 (the
opening frame is always kept), at most the kept run's 2,000 frames, and equal to the
frames drawn before it; with nothing evicted the first of them is the run's opening line,
and the frames read before the restart, when read, must come back as its first ones.
Otherwise the run did not come back.

**Every reading has an exact shape.** The page script reads the one transcript list
(its label and nothing else in it), each item as its children's names and text, the
one Start and the one Stop button of the Agent section and the badge, and returns a
token the harness gave that call, so an old answer is unread; an entry is
prompt, numbered line, product line, diagnostic, line not understood, terminal state,
degraded marker, trimmed line or recovery line only in exactly the markup and words
`AgentPanel.tsx` draws (a test reads them from its source), and anything else (another
attribute, a child element, a second list, a count written otherwise, a singular where
the product writes a plural) leaves the reading unread: never a proof, never a
contradiction. The fixture's account is read only with this launch's mode and nonce.
A transcript is tied to its launch by its prompt, or, once the prompt is trimmed, by the
nonce every numbered entry carries; an entry with another launch's nonce is a failure.
A reading taken after a page change (a launch, Stop, a reload, a kill) waits for that
change's effect first, and the page carries a token the harness set, so the readings
before and after a restart are tied to their own page, and one of the wrong page is
unread. Each judged reading is folded into the facts as soon as it is
made: a signal, a timeout or a blocker prints every fact read so far, the rest unproven.
A reading proves only with a second, independent fresh one of the same page that agrees:
a missing reading (before a restart, a last one, a second copy), one of another page, an
account of another process (another pid or start time) or one still pending leaves the fact
unproven and never counts as a contradiction. A contradiction needs two fresh readings
showing it at the same place and no later fresh reading that reaches that place without it.
Presence in the page's markup is what is read, not what is drawn: an entry hidden by a
style would still pass. `run_not_recovered` (the reload leg's panel never recovering a run
still writing) needs at least 20 fresh, independent readings over at least 25 seconds,
each of a new page with its controls and no recovery line, and the fixture's account of
the same process still writing; a slower recovery is never taken as none.

**The kill touches no other process.** The target comes from `/proc` alone: the
`tauri-driver` this session started (the one whose parent is the nearest ancestor of the
scenario's own process that started one; with none, or only another session's, nothing
is killed), exactly one process named `omnifrons-shell` with a `WebKitWebDriver` between
it and that driver, and exactly one
`WebKitWebProcess` (its name as the kernel truncates it) below that app, through any
sandbox process between them; none or more than one of either, and nothing is killed.
Right before the signal, the table is read again and the same pid must have the same
start time below the same app. A `/proc` read that fails with `ENOENT` or `ESRCH`, a
zombie, or another start time on the pid means gone; any other failure (`EIO` among them)
is unread.

**After the kill, the page's text is the leg's way.** WebDriver deletes its session when
the page crashes ("session deleted because of page crash or hang"), so one short call
checks that it no longer answers (`kill_webdriver_after_kill`) and no other WebDriver way
is tried. Every failed call prints its WebDriver error name, HTTP status, the first line
of its message (paths redacted, `(empty)` for none) and how long it took. Without the
page, the scenario prints (`kill_without_page`) the product's own device-log lines about
its web process (reason and decision, from the log named by the app's pid), whether a new
`WebKitWebProcess` runs below the app, and whether the fixture went on writing; none of
them is a fact for the derive. Then, through the app's one viewable window (by the app's
pid, checked viewable by `xwininfo`): a fresh marker put on the clipboard, a real Ctrl+A
and Ctrl+C (`xdotool`) and the clipboard read back (`xclip`, installed with the other
display tools in the workflow's shared preparation step, its `extra-apt-packages`); a copy
that still holds the marker was not made, prints `copy_unread` and is unread. This is repeated every 2 s
until a copy shows the recovery line, and once more 3 s later; one real click where Stop
was measured before the kill, only if that point is inside the window and the fixture is
alive; two copies after it, a second apart; the fixture's account read twice, a second
apart. A copy is read as strictly as a page reading: the one line `you: <prompt>` of this
launch, then each line of a known entry shape, the badge the nearest `State: ` line above
it. What the copies prove:

| Fact | What it takes |
| --- | --- |
| `kill_came_back` | The kill checked, and a copy with this launch's prompt and exactly one recovery line whose count is possible, nothing trimmed and no end (only a fresh page recovers a run), with the frames read before the kill drawn again as its first ones. |
| `kill_recovered` | That, the badge line `running`, and the click on Stop ending the fixture (so Stop was there and enabled). |
| `kill_continued` | The reading before the kill, and a later copy with a number after the recovery line past every number it showed. |
| `kill_accounted` | The click ended the fixture; the two copies after it are equal, each with the badge line and the last entry showing the same stop's end; and the equation closes in them, place by place, against the fixture's account. |
| `kill_stopped` | All of the above (L95, what S17 asks rather than the button's state): one real click at the measured place; the fixture alive right before it and gone after it by its checked pid and start time; two equal copies afterwards showing the same end on the badge and the last entry; the account unchanged over a second, as in the other legs, and not pending; the equation closed. Anything missing leaves it unproven. This leg does not show that Stop is disabled afterwards; the Reload leg does. |

A gap, a repeat, a reorder or a foreign entry seen at the same place (its kind, stream and
number, and for a gap the number before it) in two copies, with no later copy reaching
that place without it, is a contradiction, and so is the same open equation in both last
copies; one seen in a single copy, or disproved by a later intact one, is printed and
decides nothing. A copy cut short by the
clipboard loses its end, and the equation is judged only with the run's end on screen, so
a truncated copy cannot make the count short. Both last copies showing the end while the
account changes, or while the fixture still runs with its start time, is
`written_after_stop`.

**Threat model.** The harness must catch what a real change could bring into the
supervisor's framing and drop count, the shell's wire mapping and sequence, the kept run
and its eviction counts, the attachment, or the panel's transcript, markers and recovery
(34 product changes of those kinds were run against this version in a scratch copy,
through the real supervisor, fixture, kept run and panel, with the page updated for every
frame and for 3,000 and 6,000 frames at once: none ends as Pass. The right product ends as
Pass with all 22 facts with updates of 1, 64, 1,000, 3,000 and 6,000 frames, slow pages,
WebDriver noise and a slow sink. Of the changes that act only on entries never drawn, a
line lost there, a trimmed line one too few or one too many, and a marker moved from the
first drawn entry back into the stretch are caught; a marker moved within the stretch, or
from it onto the first drawn entry, is not, as the table below says). Not in scope: a product written to deceive the measurement, for example
one that recognizes the fixture's lines, rewrites its own counts to match, or hooks the
page scripts. A limit of the measurement leaves a leg unproven or is disclosed below; it
never makes a run pass by omission or fail by assumption.

**The script removes only what it created, and no line holds a path.** As
`vp-s2-linux.sh`: a root inside any Git repository or already holding `ws` is refused
(exit 2), `ws` is created after the AV gate with an exclusive `mkdir` and removed on exit
only then, the caller's GTK bookmark is restored, and everything printed after the
argument count goes through `procedures/vp-s2-redact.sed`; the workflow step's first
command sends both of its streams through it too, and the scenario redacts every line it
prints, failed calls' messages included, with `redactLine`: `redactPaths` after any run of
three or more slashes that starts a path (after a non-name character or a flag) is cut to
one, so `///tmp/x` is redacted as `/tmp/x` is. The filter does the same for any number of
leading slashes, and a test checks the two agree for one to seven.

**What the run does not prove:**

| Not proven | Why |
| --- | --- |
| That the supervisor's queue holds 1,024 frames, or the kept run 8 MiB | The page shows only that drops happen and what the markers count; the flood's lines are small, so the kept run's 2,000-frame bound binds before its byte bound. The crates' own tests pin both. |
| That a person saw every marker | A marker on an entry later trimmed lives on only as the trimmed line's count; the harness reads the page after the run, not each entry as it is drawn. |
| Which of a dropped frame's bytes were a message or a diagnostic | A marker counts frames of both streams; the equation adds both. |
| A shell diagnostic hidden among trimmed, never-drawn or evicted entries | It makes the count exceed what was written, so such a run is unproven, not failed. With updates of 3,000 frames or more, a diagnostic the shell writes among the flood's lines is likely to land there. |
| Where the drops of trimmed or evicted entries fell | The trimmed line and the recovery line give only counts. A reading with entries behind them proves no equation; the flood is proven only from the page's record, and the reload and kill legs only while nothing is hidden, which their short runs keep. |
| Which entries an update trimmed before drawing them, and where in that stretch their drops fell | They are accounted for by number at their update's edge (`flood_by_number` prints how many). A marker moved within such a stretch, or from its last entries onto the first entry drawn after it, leaves every count the same and is not seen; a line lost there, or a trimmed line that counts one too few or too many, is. |
| What was evicted from the kept run | The recovery line gives its count and drops only; the recovered flood closes them by number (`flood_recovered_by_number`). |
| That React draws an update in the order seen | The record pins each update by the order removals, the trimmed line's change and additions come in, as seen with the real panel; steps in another order leave the flood unproven. |
| That an entry is drawn | The harness reads the page's markup (and, in the kill leg, the text WebKit copies); an entry present but hidden by a style passes. |
| Live frames a dead page never got | They are in the kept run and come back on attachment; what a dead page held before it died is not read. |
| A page that keeps dying, and the give-up dialog | The kill leg kills once, after the page is ready; the bounded reloads and the dialog are the shell's own tests' (S16), and a death before the first page load is another fix. |
| The recovery after a window closed, or after the app restarted | Nothing is kept on disk (S12); closing the app with an agent at work is S18. |
| A `pty-cli` run's terminal text | Only the `stream-json-cli` line path is driven. |
| A line not understood that looks like a message | The panel draws a line it cannot parse as its raw text with no mark; a non-JSON line is told apart only by its raw form. |
| A stop that had to escalate to `SIGKILL` | The fixture dies on the stop's SIGTERM; `killed` is accepted but not provoked. |
| An exact count when a stop lands while a line is being written | The fixture's account then says a line is pending, and that leg's equation stays unproven. |
| That Stop is disabled after the kill leg's stop | A copy of the text cannot show a button's state; the kill leg proves the stop by its effects, and the Reload leg shows Stop disabled. |
| That the copied text is the whole page | A select-all and copy gives what WebKit puts on the clipboard; a copy that did not replace the harness's marker is unread. A line lost once, or lost twice and then present in a later copy, decides nothing; a loss the clipboard made at the same place in two copies with no later copy reaching it would be taken as a contradiction. |
| Stop outside the window | If the measured point is not inside the window, nothing is clicked and the kill leg's stop stays unproven. |
| Windows or macOS | A Pass here is the Linux packaged-build half of VP-S15 only. |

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
