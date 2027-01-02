# Omnifrons Target Architecture

**Document role:** Product boundary, system invariants, shared terminology, and component responsibilities  
**Status:** Draft  
**Normative force:** Non-binding target direction; requirements are acceptance gates, not current guarantees  
**Accountable role:** Project Maintainer  
**Named person:** Unassigned  
**Approver role:** Project Owner  
**Approver named person:** Unassigned  
**Effective date:** None  
**Supersedes:** None  
**Name status:** Selected public name; preliminary screening complete, formal trademark clearance pending

## Document authority

This draft does not silently supersede earlier architecture, components, visual design, or OpenClaw-specific handover documents. Each prior claim must be marked current, amended, historical, deprecated, or superseded. An unresolved conflict blocks implementation of that behavior.

| Artifact | Owns |
| --- | --- |
| Target architecture | Boundaries, invariants, shared terminology, component responsibility |
| Roadmap | Maturity sequence, scope, evidence, and promotion |
| Compatibility policy | Public surfaces, versions, migration, deprecation, and support |
| ADRs | One technology/legal decision's rationale, alternatives, status, and evidence |
| Planned protocol/security/verification artifacts | Executable semantics and acceptance tests for their named concern |
| Product naming note | Selected name, clearance process, and third-party mark rules |

No current draft has binding precedence. After acceptance, documents govern only their owned scope; overlap requires explicit reconciliation rather than a generic “latest file wins” rule.

## Product boundary

Omnifrons is a cross-platform human-facing facade over harnesses the user installs and authenticates independently. It provides one logical agent with a consistent conversation, project, task, memory, and control surface while the harness or provider may change.

Omnifrons owns interaction, logical identity, routing, supervision, normalized state, checkpoint/handoff coordination, recovery, and truthful capability status.

It does not own model inference, provider accounts, hidden reasoning, private vendor sessions, harness credentials, an autonomous agent runtime, source-control history, canonical notes, or Engram database internals.

## Shared terminology

- **Workspace Git roaming:** Git history/conflict transport for portable workspace content.
- **Engram Git Sync profile:** Engram's supported Git-based memory export/import mode.
- **Engram Cloud profile:** Optional alternative memory synchronization authority.
- **Logical agent:** Omnifrons-owned durable identity; never a vendor session ID.
- **Agent definition:** Proposed by [ADR-0005](adr/0005-agent-identity-and-portable-definition.md): the project-root artifact (canonical `AGENTS.md`, wrapper, skills index) a Logical agent runs; portable configuration that never authorizes execution.
- **WorkspaceRoot:** Registered parent for projects and portable Omnifrons state.
- **ActiveProjectRoot:** Selected project and default harness `cwd`/requested scope.
- **Scope mode:** `sandbox-enforced`, `harness-enforced`, or `advisory`.
- **Handoff commit:** Disposable Omnifrons-managed Git commit that transports approved in-progress file state without changing user history.
- **Checkpoint:** Portable task/context envelope; it references but does not replace authoritative artifacts.
- **Claim:** Verified transition making one handoff current on a receiving device. Publication alone is not a claim.
- **Startup brief:** The bounded facts-and-references package handed to a harness as startup context after a switch or claim — goal, active project, task state, validations, unresolved risks, and artifact references drawn from the checkpoint. Always untrusted input: it cannot restore approvals, executable profiles, secret references, or permission elevation, and side effects require fresh approval.
- **Context Catalog:** Metadata registry for the heavy-asset tier: logical identity, relationships, provenance, remote locator, availability, size, and integrity metadata for every asset, local or remote-only. It lets the Orb and diagnostics keep the complete graph visible without pretending remote bytes are local, and it is never the content authority (ADR-0003).
- **Context Orb (Orb):** The dashboard's central visual: a read/status projection of the knowledge, memory, delivery, and catalog planes showing the active model, skills, memory, context, routines, and applications. Never a persistence, synchronization, or conflict-resolution authority. Presentation is specified in the [Context Orb presentation specification](context-orb.md).

## Proposed invariants

1. Human approval remains authoritative for provider choice, risky actions, portable-work selection, and conflict resolution.
2. Portable state is versioned, validated, secret-free by contract, and recoverable; current implementations must expose any unverified assumption.
3. Live databases, credentials, caches, indexes, process state, and live `.git` directories are never roaming payloads.
4. The renderer has no generic shell or unrestricted filesystem capability.
5. `ActiveProjectRoot` is always the requested scope, but it is a security boundary only in `sandbox-enforced` mode.
6. Structured harness transports are preferred; PTY is an explicit degraded fallback.
7. Each data plane has one **observed** active sync authority; conflicting external configuration blocks handoff.
8. Pending, stale, forked, conflicted, uncertain, partial, and orphan-risk states are never shown as complete.
9. Synchronized content is untrusted data and cannot restore approvals or authorize execution.
10. The Orb is a projection of authoritative sources; it is never itself a persistence, synchronization, or conflict-resolution authority.
11. Every Markdown file is always local and non-evictable; cloud-only content is restricted to the separate heavy-asset tier.
12. A remote-only Orb node becomes local only after explicit hydration and integrity verification.

## Components and trust boundaries

```text
Human
  -> untrusted renderer
  -> typed IPC
  -> application coordinators
  -> framework-independent domain
  -> bounded ports
       -> ProcessSupervisor -> user-installed harnesses/providers
       -> GitCoordinator -> installed Git
       -> MemoryCoordinator -> supported Engram CLI/MCP
       -> KnowledgePort -> always-local Markdown / optional Obsidian capability
       -> BlobStorePort -> local or on-demand heavy assets
       -> DeliveryPort -> OpenSpec
       -> SecretStore -> OS credential service
```

The proposed Tauri/Rust/React implementation is conditional on ADR-0002. No framework choice changes the trust model.

Application coordinators own session, harness routing, checkpoint, workspace, memory, Git, recovery, and voice workflows. Provider-specific parsing remains inside adapters. Machine-local storage is reconstructible unless the compatibility policy explicitly makes a format portable.

## Harness integration

### Executable approval

Synchronized configuration may describe a harness but cannot approve it. Approval is device-local and binds canonical path plus available file identity/signature/digest, version, adapter, transport, plugin inventory, and security-relevant configuration. Material change or a failed pre-launch re-probe requires renewed approval.

The approval lists show, for each active approval, whether its executable is still there: when the shell lists approvals it resolves the canonical path and reads the metadata there (it does not open or hash the file), and reports `present`, `missing` (no regular file there any more, or a symlink now takes the path elsewhere, which the gate denies as a shadowed path) or `changed` (a regular file of another size). Both lists name a missing or changed executable, and the Agent panel lists such an approval as a disabled option, so the operator does not pick an approval the gate would deny. This is a hint for the operator, not a check: a file of the recorded size can still hold other bytes, and the pre-launch re-probe with its digest comparison still decides every launch. The lists also follow approvals as they change: the renderer's approve and revoke calls announce each recorded change, and the Agent panel reads the list again.

### Scope modes

- `sandbox-enforced`: an OS sandbox or equivalent verified mechanism enforces declared filesystem/network/process limits.
- `harness-enforced`: a supported native harness control enforces the declared limit; Omnifrons reports its dependency and tested version.
- `advisory`: Omnifrons sets `cwd` and instructions but the harness retains normal user permissions.

PTY is advisory unless independently sandboxed. Approval mediation covers only operations visible through the verified adapter; the UI must not imply control over hidden harness/plugin actions.

### Transport and events

Preference order is documented machine protocol, structured streaming CLI, then PTY.

The planned adapter/event contract must define capabilities, epochs, sequence ownership, per-transport ordering, gap detection, deduplication, acknowledgements, replay retention, overflow, cancellation, and terminal states. Initial semantics are at-least-once with idempotent consumption. Independent stdout/stderr streams have no promised total order, and exactly-once delivery is not claimed.

PTY bytes and escape/OSC sequences are untrusted active content. AEC-001 must normalize only allowlisted terminal controls into typed actions, render unsupported sequences inert or drop them with diagnostics, and never treat raw terminal bytes as authorization. Clipboard, hyperlink/navigation, title, notification, and file-transfer actions require the RCS-001 policy described below.

Each adapter run also keeps a harness log: the frames the shell received from the harness, written as one JSON object per line (a header, the stdout and stderr text frames with their `continued` and `droppedBefore` fields, and the final state), so a reviewer can read the exact lines the product parsed. It is stored in the app's local data directory as `harness-logs/<run id>.jsonl`, never under the project, readable only by the user (mode 0700 for the directory and 0600 for each file on Unix; the default ACLs of the user's data directory on Windows). A log holds at most 8 MiB of text frames, after which frames are counted and a truncation marker precedes the final state line; the newest 64 logs are kept and older ones are deleted when a run starts. The log is not redacted, because it is exactly what the harness printed: whoever archives one as evidence removes secrets first. The renderer receives the run id and the fixed relative name to display and never the path. A log that cannot be created or written raises one diagnostic and the run continues without it.

The shell also keeps a device log of its own `tracing` events, so a problem on a user's device leaves a trace after the app is closed. It is stored in the app's local data directory as `logs/omnifrons-<seconds>-<nanoseconds>-<pid>.log`, one file per launch named by the launch time, readable only by the user (mode 0700 for the directory and 0600 for each file on Unix; the default ACLs of the user's data directory on Windows). The subscriber is installed as soon as that directory is known during startup, and records sent through the `log` crate, as Tauri and its dependencies send theirs, are bridged into it at the same level, under their own target and without their source file or line; events and records emitted before then are not written. `OMNIFRONS_LOG` sets the most verbose level written: `error`, `warn`, `info`, `debug` or `trace`; unset or any other value means `warn`. Each line passes through the same secret scrub as a checkpoint (`scrub_secrets`) before it is written; the scrub knows a credential only by its shape where it is written whole, so a secret split across two fields (`key=sk- rest=abcdefghij`) is outside it. Each line is written straight to the file, so a panic's report is on disk before the panic unwinds. A file holds at most 8 MiB of scrubbed lines, after which a truncation marker is the last line and later events are dropped; the newest 16 logs are kept, this launch's included, and older ones are deleted at startup (a log dated more than five minutes after this launch, written before the clock was set back, counts as older than every other; after a shorter step back the logs keep their order by date, so the oldest goes and never a recent one), leaving alone any file whose name the shell does not write. The log is local: nothing reads it back and it is not part of any checkpoint, brief or bundle. A log that cannot be created leaves the app running without one, with the reason on stderr; one refused because another subscriber was installed first removes its file, so no empty log is left behind; a `log` bridge that cannot be installed leaves the log on, with a warning in it; and a failed write is dropped.

A run also ends on its own: from spawn, the supervisor polls for the child's exit whether or not its output is still open (every 250 ms for the first minute, then every 2 s; once the output closes, every 10 ms for the first seconds, every 250 ms until a minute has passed, then every 2 s for as long as the child lives, logging once when that minute is up), and sends the terminal state frame, so the panel ends the run and the harness log gets its state line without Stop; a child that closes its output but keeps running is finalized only when it exits, and Stop keeps the last word on a child it is signalling. A Stop that escalates to SIGKILL after its deadline marks the run before it signals, so whoever reaps the child afterwards (that Stop, a concurrent Stop, the supervisor's own poll or an `observe`) records `Killed`, in the entry, the state frame and the harness log, never the bare signal exit; a child that ends on SIGTERM within the deadline stays `Exited`. Once the supervisor notices the child's exit, its output readers get a grace of 2 s to finish; since the exit is noticed at the next poll (within 250 ms in the child's first minute, within 2 s after it while the output is open), and on Linux a census walk still in flight at the exit is awaited first, for at most 1 s (a refresh still waiting for another child's walk folds that walk when it ends if it started after the census it folds into, and no walk starts once the supervisor has noticed the exit, since it could no longer link a descendant to the child), a run whose readers linger ends at most about 5 s after the exit. A Stop that finds the child already exited waits for such a walk the same way, at most 1 s, and folds what it found; a walk still unfinished at that bound, whether the reaper or a Stop gave up on it, makes the verdict `OrphanRiskUncertain`, never a clean exit, since only that walk may have sighted a descendant that escaped the group. A descendant that inherited the output can hold it open past that: the run then ends anyway as `orphan-risk/uncertain`, preceded by a stderr diagnostic that a descendant still holds the output open; the state frame stays the last frame, so whatever that descendant writes later is discarded and its byte count logged once as a warning when its reader ends. The descendant is left running, and Stop can still signal the process group while a trusted member is still in it with its original start time: a descendant the census sighted while the child lived, or a group member read at the exit, which the supervisor detects without reaping (`waitid` with `WNOWAIT` on Linux) so that the zombie child still holds the pid that is also the group's id, and reaps only after that read; that read trusts the group only if the zombie carries the start time recorded for the child at spawn. It is one full walk of `/proc`, so it adds one walk to the end of every run that exits on its own (about 20 ms with 1,400 host processes, measured for #197), an accepted budget: the group's members cannot be listed any other way. Otherwise Stop reports the recorded state unchanged, since the group id may have been recycled: a process first seen after the reap can count toward the verdict but never authorizes a signal; the same grace applies after Stop when a descendant beyond its reach holds the output. A self-exit signals nothing: on Linux the descendant census is taken while the child lives (at spawn, every 250 ms for the first minute and again for a minute after the output closes, then every 30 s, the walks merged as a union of sightings from which only the ones no longer alive are dropped, so its bound of 4096 counts descendants alive at once; one walk of `/proc` at a time serves the census refreshes of every running child: a refresh folds only a walk that started at or after it was requested, so each child keeps its own window, and refreshes waiting on the walk in flight share the next one, so at most one refresh walk runs at a time whatever the number of children (a walk still running after 1 s is taken for stuck, and refreshes walk on their own until it ends): about 0.2 of a core for 16 children, against about 0.08 for one, on a host with 1,400 processes; the census taken at a child's spawn and the one at its exit still walk on their own), and any recorded descendant or process-group member still running at the exit makes the verdict `orphan-risk/uncertain`, a recorded one that left the process group being named (pid and command name, with its control characters stripped) in a stderr diagnostic just before the state frame. A descendant that leaves the group and loses its parent link to the child between two census walks (for example `setsid` followed by the child's exit within one interval, or a double fork) is not seen. A Stop that lands after the child exited, before the supervisor reaped it, sweeps the descendants this census sighted, as Stop does for a running child, since its own walk of the exited child can link none to it; each census walk is shared with Stop as soon as it ends, and Stop reads the census once its own walk has found the exit, after waiting for a census walk still running at that moment (see below), so a descendant only that walk sighted is swept too, or the verdict is uncertain. A Stop whose own walk still finds the child alive keeps that walk, as on a running child, so when the child exits during it, a helper that walk reads only after it was reparented is missed too. `observe` defers to a claimed reaper while it keeps polling (its slowest cadence is 2 s) and takes over only after a stall grace of 6 s (three times that cadence) without a poll, logging the stall once, so a stalled reaper degrades to the pre-reaper verdict instead of a run that never ends; past the settle wait (five seconds, part of the reaper pacing) it reports the reap-derived state, and a late settle verdict is always discarded with a warning.

A launch never leaves the renderer waiting: the shell runs `harness_spawn` as its own task under a watchdog (`LAUNCH_BUDGET` in `ipc/commands.rs`) and answers a panicked task with `launch-panicked` and an elapsed budget with `launch-timed-out`, each naming the last launch step reached (`workspace`, `gate`, `launch-plan`, `run-preparation`, `spawn`, `subscribe`, `forwarder`), so the panel shows a banner instead of waiting. The watchdog records the child as soon as the supervisor forks it. A child recorded when the caller is answered with an error (panic, timeout, or a failure inside the budget) is stopped through the supervisor, as is one held by a launch task that ends after its caller gave up on a timeout (finishing, failing or panicking) and one recorded within one budget after the timeout; a child forked later by a launch task that never ends is not covered. Each stop has a bounded deadline like `harness_stop`'s and a bound on waiting for the supervisor, and the result is logged with the process id. A process-wide panic hook also logs every panic (thread, location, message) through `tracing` before the default stderr report, and a failing logger never replaces the panic being reported, because the command framework never settles the promise of a command whose future panics.

Closing the application's window does not leave a supervised run behind silently. Tauri ends the process with `std::process::exit` and drops no managed state, so the supervisor's own `Drop` never runs there; the shell handles the run events instead (`src-tauri/src/close_guard.rs`, with `close_guard/stop.rs`, `dialog.rs` and `signals.rs`). Only the close request of the application's window (`main`) and the application's own exit request decide a close; another window's close decides nothing. Such a request, when no close is under way, shuts the launch gate (`RunTracker::shut_gate`), reads what is live under it and takes the decision in one step under the decision lock; a "Go back" opens the gate and returns the decision to idle in one step under the same lock, so a request can never find the gate opened behind its decision. The lock order is the decision, then the run tracker, then the supervisor's tables, and neither GTK nor the dialog is called with the decision lock held. What is live is read launches in flight first, then the children the supervisor's `observe` calls running, adapter or demo, so a launch that becomes a child between the two reads is still seen; running includes a child whose leader ended while its workers still hold the output, until its verdict, and one whose stop is still sweeping, and, past the limit after which `observe` stops waiting for a stalled self-exit reaper, only a child that has not exited, as `observe` would then find (one rule serves both). That read takes the supervisor's table locks and peeks at an exit without reaping it (`waitid` with `WNOWAIT`), never walking `/proc`, so it is cheap on the main thread; where an exit cannot be peeked (off Linux) such a child counts as running. Behind the shut gate every launch (a Start, a switch's restart, a handoff's resume, a demo) is refused before anything is forked with `app-closing`, "Omnifrons is closing, so no agent can start now." With nothing live the window closes without asking and the gate stays shut; if that close does not end the application (another window is still open), the close goes back to idle and the gate opens. With something live the close is held and one native dialog asks, shown without blocking the main thread and independent of the page: it names the running agents, or, when only launches are pending, says "An agent is starting", and offers "Stop and close" or "Go back" (dismissing it goes back). The gate stays shut while the dialog is open and while the stop runs, and opens again when the user goes back, when the dialog could not be shown or its callback was dropped unanswered, and, on Linux, when it was destroyed without an answer: the shell looks for the dialog on the main thread every 100 ms after showing it until it is seen, and the next close request asks GTK, on the main thread, whether a message dialog with exactly that title and message is still a toplevel window; one seen before and now gone, or never seen within 5 s, is taken as lost. The application's own exit request looks for a lost dialog in the same way. Each dialog has an identity: only the dialog that should be on screen may answer or be judged lost, so the late callback of one that was replaced does nothing. On macOS and Windows a dialog counts as open until it answers or its callback is dropped. A second close while the dialog is open or the stop runs is ignored, so there is never a second dialog over a live one and never a close behind it.

"Stop and close" stops every live run off the main thread, each on its own thread through the supervisor's own stop with the panel's 2 s deadline, within 15 s in all. A stop that fails, is `orphan-risk/uncertain` or does not answer in time is logged with the process id and the kind of result (never a prompt, a path or output), and the rest goes on: launches in flight are waited for and the children they start are stopped, then, if every stop so far was confirmed, the harness logs are awaited, then it looks once more and stops any child found. The end is confirmed only when every stop answered an exit or a kill, nothing is left running or launching, and every adapter run that was live when the gate first shut, or became live before it opened again, finished with its harness log holding it to its state line; a run whose log could not be opened or written, or whose output ended without a state, is not, and that result is kept until the gate opens, whatever closes or launches come between. Confirmed, the application exits. Not confirmed, a second dialog says so, "Close anyway" or "Go back", and the answer is logged. Every exit through the event loop (after a dialog, after the last window is destroyed without a close request, or the platform's own quit) ends the runs on a thread of its own: the same stop for at most 5 s, then the supervisor's explicit `shutdown` for what is left; the event loop waits for it at most 12 s. `shutdown` does once what the supervisor's `Drop` does: it refuses every later fork; a spawn holds the process-wide spawn lock from its last check before the fork until its child is registered or ended, and `shutdown` takes that lock after refusing (waiting at most 2 s), so no fork is half done when it kills; then it kills the process group of every child still running and reaps it (200 ms each) on Unix, marking each reaped child ended, or terminates its job on Windows; on Linux it then sends `SIGKILL` at once, without waiting, by identity (process id and start time, each re-read right before its own signal; one that cannot be read is skipped alone, with a log line, and the few microseconds between that read and the signal remain, since no pidfd is used), never by a group number that may have been reused, to what it proved of the runs it ends (see the rule below): every descendant a walk of the run's child once proved, detached or reparented ones included, kept beside its entry from its registration through whatever reap (by a stop, by `observe`, by its self-exit reaper) for as long as the entry is kept, and kept apart from the census's verdict: a walk that fails still makes the verdict `orphan-risk/uncertain`, as before, but never erases what was proved, and a later good walk drops only what it shows gone or replaced; at most as many as the census's sightings bound (4096), past which one first proved later is not kept; the census of each stop of the run still in flight; the group members read at its child's exit, kept until its verdict is recorded; and the members a verdict kept of its lingering group; then it waits at most 1 s for its runtime thread. It writes no state frame for a child it ends.

Which runs the shutdown ends, on every exit and signal (owner, L121): closing leaves open what a finished agent left open. It ends the processes of a run still running as `observe` says: its leader alive, or its leader ended and its verdict still owed, while its workers hold the output or the supervisor is still settling it. It ends everything proved of a run that was asked to stop, by the user's Stop, by "Stop and close", or by the stop an exit or a signal starts, whatever that stop answered, including a stop cut short by a second SIGINT and one that ended `orphan-risk/uncertain`. It never touches the processes of a run that ended by itself and has its verdict, whatever that verdict was: a server or a watcher left by an agent that had already finished goes on running after Omnifrons closes, in the run's process group or detached, whether its census sighted it, the read at its exit found it, or its verdict kept it as lingering. A Stop of such a run does what it always did (it answers the recorded verdict, and signals the lingering group only while a member is provably still in it), and does not make it a run asked to stop. The decision is taken once per run, under the same table locks that give `observe` its answer and before anything is killed; a verdict that arrives right after does not save the run, since it was running when decided. A new run on a process id an earlier run had inherits none of it. On macOS, with no census and no exit read, the shutdown reaches only the process group of a child not yet reaped, so a run whose leader ended while its verdict is owed has its workers left, like a self-ended one. On Windows the close terminates the job of every child not yet reaped; a run that ended by itself had what was still in its job terminated already at its reap (the verdict is then `orphan-risk/uncertain`) and its job closed with its entry, as it always did, so on Windows a finished agent's server does not outlive the agent, unless it broke away from the job. A fork still inside `exec` after those 2 s (an executable on a hung file system) is logged as an error; when it returns it kills and reaps its own child and refuses, provided the process still runs. On Unix, SIGTERM, SIGHUP and SIGINT to the application end it in order, without asking and over any open dialog: the gate shuts in the same decision step that records the signal, without reading the supervisor's tables, then the same 5 s stop and the shutdown run on a thread of their own, started before anything is logged, then the process exits with the shells' status for the signal (143, 129, 130). While that runs a second SIGINT cuts the stop short, so the shutdown kills what is left, by the same identities, before the exit, and any other signal is ignored. On Linux a signal the application was started with ignored (`nohup`, a background job), read from `SigIgn` in `/proc/self/status`, is left ignored; on macOS the three are handled whatever their state at start. The shell catches them on its async runtime (tokio's `signal` feature); a child does not inherit that, since `exec` resets a caught signal to its default and the supervisor's spawn passes no ignored signal or blocked mask of its own, on the pipe path and the pseudo-terminal path alike (`src-tauri/tests/child_signals.rs`).

No step of a stop, a shutdown or an exit waits for the device log: every line, the supervisor's included, is queued and one writer thread writes them in order (`src-tauri/src/device_log.rs`), the queue holds at most 1 MiB, a line past it is dropped, which wakes the writer, and the writer then says how many were in a line of its own, which the final flush waits for like any other, and the shutdown's last step, like the panic hook, waits at most 500 ms for the queue to reach the file. A line can be lost when the file stalls: past the queue's bound, still queued when that wait ends, or queued when the process is killed. The bounds above therefore hold with a stalled log, plus that final 500 ms.

A Stop without a close, unchanged by this, does not reach a worker its census sighted once that worker's parent ended and it was reparented before the Stop (its walk at the Stop links it to the child no more): the Stop reports `orphan-risk/uncertain` when the worker stayed in the child's process group, and a clean exit when it had left it, and the worker goes on until the application's shutdown, which ends it by identity, since the run was asked to stop. A Stop's sweep still reads its recorded processes as one batch before it signals them, so one that cannot be read leaves that round unsignalled and the verdict `orphan-risk/uncertain`.

Two steps of the close path are exercised only by the stand-in probe, not by a test: that the application's exit request passes its code on (which decides whether it can ask) and that a request held is vetoed, since Tauri's mock runtime never emits an exit request with a code and the event cannot be built in a test; the rule itself is a pure function that is tested.

What can still escape: a `SIGKILL` of the application, and on Linux GTK ending the process when the display connection goes away (it calls `_exit`, as at the end of a desktop session), since no code in the process runs; a signal that arrives before the shell registered its handlers, early in setup, which ends the application at once as before; a process left by a run that ended by itself, by design (above); a descendant the supervisor's descendant census never sighted (for example a double fork between two census walks, or one started after the last walk and outside its child's process group), which neither the stop's sweep nor the shutdown reaches; on macOS, where there is no census, every descendant outside its child's process group; and the child of a fork stuck past the shutdown's 2 s when the process exits before that fork returns. After a `SIGKILL` or a display loss a pipe child goes on until it writes to its closed output (and on after that if it ignores `SIGPIPE`, as Node.js does), while a pseudo-terminal child gets `SIGHUP` from the kernel when the master closes. On Windows each running child's job object ends it with the application in every case. Known gaps, left as they are: for the macOS stage, the default application menu's Quit reaches the event loop as an exit, not as a close request, so it stops the runs and shuts down without asking; and on Linux the window's message that it gave up reloading a dead page can appear over an open close dialog.

## Model and harness switching

A model change is a checkpoint-and-restart handoff, not a transparent transfer of a vendor session.

1. If work is active, the outgoing adapter requests a bounded summary and Omnifrons adds deterministic evidence: current goal, active project, changed files, task state, validations, unresolved risks, and artifact references.
2. The adapter performs its harness-specific graceful-stop operation. `/exit` is only one possible implementation and is never hard-coded as a universal protocol.
3. Before the restart, the switch preview states whether the selected harness's host reaches the canonical agent definition from the `ActiveProjectRoot`, from the loader table's row for that host (ADR-0005, decision 4): `reaches` through a named file, `unreached` naming the missing or shadowing file, or `uncertain` for a host without a row or an adapter without a chosen host. The verdict carries the row's source, access date and status; it is a claim about the host, never a guarantee.
4. Omnifrons starts the selected, user-installed harness in the same `ActiveProjectRoot` after device-local approval and capability probing.
5. The new harness receives the checkpoint as startup context, which references the agent definition by path and digest, and independently validates the referenced workspace state.

If quiescence, shutdown, checkpoint integrity, or workspace consistency cannot be proven, the switch is `uncertain` and requires human review.

A switch proves those four conditions and no other plane. On one device the memory store and the Git working tree are read in place by the new harness rather than transferred, so the composite quiescence that the handoff protocol requires before publication does not apply. The switch takes that protocol's degenerate path, `prepared` -> `claimed`, or ends `uncertain` or `aborted` ([handoff-transaction-protocol.md](handoff-transaction-protocol.md#document-authority)).

## Workspace and artifact access

Portable references use logical artifact IDs and workspace-relative identity where possible. A receiving device must resolve the project unambiguously before launch.

Knowledge, OpenSpec, or metadata outside `ActiveProjectRoot` is supplied through mediated, bounded, read-only retrieval. A harness receives selected content plus provenance, not an unrestricted raw path. Direct access outside the project requires separate itemized elevation.

Write access is symmetric. A harness never writes into the heavy-asset tier, another project, or the vault directly: it writes generated artifacts into the project's declared outbox — a run subdirectory of it, for a run Omnifrons launched — and requests publication, and Omnifrons validates, publishes, and registers the artifact in the Context Catalog. Mediated, bounded publication is the only write path into the heavy-asset tier; only a registered artifact has a portable reference, and direct write access outside the project requires the same separate itemized elevation as direct read access (HAP-001).

Canonical paths resolve symlinks/junctions before Omnifrons authorization. In advisory mode this validates Omnifrons operations, not arbitrary harness behavior.

## Initial portable-work contract

This is the selected pre-alpha contract for in-progress files.

### Preconditions and preview

1. The active project is a supported Git worktree with a resolvable `HEAD`.
2. Merge, rebase, cherry-pick, bisect, conflicted index, or unsupported worktree state blocks automatic handoff.
3. The harness is quiesced. If the adapter cannot prove zero in-flight mutation, Omnifrons stops it before final inventory; if state can still change externally, handoff remains `uncertain` and cannot auto-claim.
4. Omnifrons reads eligible source bytes into isolated temporary Git state, records tracked content/deletions, staging differences for explanation, approved-candidate untracked files, and every exclusion/block. It computes each candidate path's Git mode, size/type, object/content digest, and relevant symlink/LFS metadata, then builds the immutable candidate Git tree and a canonical per-file manifest **before approval**.
5. The human previews the exact base-to-candidate diff, candidate tree hash, manifest digest, per-file/content digests, selected paths, deletions, sizes/types, symlinks, binary/LFS and submodule/nested-repository status, secret warnings, and every exclusion.
6. Approval binds the handoff ID, base commit, immutable candidate tree hash, and manifest digest. For tracked paths, the candidate contains worktree bytes read at candidate-build time; the user's index is recorded but never mutated.

A later source change does not alter the approved tree. It remains local and is reported as post-candidate drift. Including later bytes requires building a new candidate tree and obtaining a new preview and approval; publication never substitutes current worktree content for approved content.

### Initial exclusions and blocks

- Ignored files are excluded and cannot be opted in until a dedicated secret/data policy supports them.
- The outbox a project's asset policy declares, including every run subdirectory under it, is excluded from handoff candidacy regardless of ignore status; its content reaches another device only as a registered artifact through the heavy-asset tier (HAP-001).
- Known credential locations and detected high-risk secret material block inclusion. Detection cannot prove absence; residual risk is disclosed before approval.
- Special files, devices, sockets, and unsupported permissions/metadata are excluded.
- Symlink target content is never followed implicitly. Links escaping `ActiveProjectRoot` are blocked; an internal target must be independently tracked/selected.
- Nested repositories are blocked unless independently checkpointed.
- Dirty submodules block. A clean submodule pointer is allowed only when the referenced commit is verified reachable by the receiver's configured transport. The pre-alpha slice is stricter: every submodule pointer change blocks for now ([Pre-alpha choices](#pre-alpha-choices)).
- Binary or oversized files block unless their type and configured size limit are explicitly supported.
- LFS content blocks unless Git LFS, filter execution, object upload, and receiver availability are all verified.
- Execution-capable Git filters/hooks/configuration block the snapshot unless the planned threat model and explicit approval cover that exact operation.

### Commit creation and publication

Before approval, Omnifrons uses isolated temporary index/state derived from the base commit to write the candidate objects/tree and canonical manifest without creating or moving a ref. After approval, it revalidates the approved tree and manifest digests and creates a commit parented to the base that references **exactly that immutable tree**—without rereading the worktree. Any digest mismatch blocks publication and requires a new candidate/approval. It updates only:

```text
refs/omnifrons/handoffs/<logical-agent-id>/<handoff-id>
```

It does not checkout another branch, change `HEAD`, alter the user's index, run user hooks, reset, merge, force-push, or rewrite user history.

The exact managed ref is pushed explicitly to the configured Git remote. A consumer file-sync provider may carry ordinary workspace files, but Omnifrons never synchronizes a live `.git` directory through it or treats provider upload as Git convergence.

The handoff commit is disposable and may later be cherry-picked, squashed, or replaced by the user's normal commit. Omnifrons never presents it as a required permanent branch.

### Receive, conflict, recovery, and cleanup

The receiver fetches the exact managed ref and verifies project identity, base, commit, manifest, and handoff state vector. It previews application before changing a worktree.

If histories diverge, the receiving worktree is dirty, or clean application is unproven, Omnifrons opens/uses an isolated recovery worktree where supported or blocks for human resolution. It never force-resets, auto-resolves semantic conflict, or overwrites either side.

Managed refs are listed, resumable, and pruned only after claim/abort confirmation and a documented recovery window. Cleanup deletes only Omnifrons-managed refs/temp state; it never deletes user branches or work. A failed publish retains the local ref and manifest for retry. A failed receive retains the fetched commit and conflict evidence.

### Pre-alpha choices

The user chose these for the pre-alpha slice, which implements this contract for the workspace plane only ([HTP-001 § Pre-alpha workspace slice](handoff-transaction-protocol.md#pre-alpha-workspace-slice)):

- **Untracked files** travel only when the user selects them, one file at a time; none is selected by default. Two technical defaults, not user choices, go with it: a binary file (a NUL byte in its first 8,000 bytes) needs the same opt-in, tracked or not, and a changed or selected file over 5 MiB blocks.
- **Remote:** the current branch's upstream remote. Without an upstream the handoff blocks with `no-upstream`; no other remote can be chosen.
- **Secrets block the handoff.** It cannot be approved while an included file is flagged, and the preview names each file and its reason. To continue, the user removes the secret, or deselects the file if it is untracked, and builds a new candidate. Two checks flag a file:
  - credential paths, by file name: `.env` and `.env.<anything>` except `.env.example`, `.env.sample`, and `.env.template`; SSH private key names (`id_rsa`, `id_ed25519`, and the other algorithms, with suffixes such as `id_rsa.bak`, never a `.pub` key); the extensions `.pem`, `.key`, `.p12`, `.pfx`, `.jks`, `.keystore`, and `.ppk`; and `.netrc`, `_netrc`, `.git-credentials`, `.pgpass`, `.pypirc`, and `.htpasswd`;
  - text content, through the `scrub_secrets` heuristic, after setting aside two known non-secret shapes: a Git object ID (exactly 40 lowercase hex characters with no letter or digit beside it) and a `sha256-`, `sha384-`, or `sha512-` integrity value, so a lockfile is still scanned but its hashes do not block it. Binary content is not text-scanned.
- **Git authentication:** consent once per remote. Before Git first reaches a remote, the app shows the helpers, SSH command, and other configuration Git would use with it, and the user approves; when that configuration changes, it asks again.
- **Consume** into a new isolated worktree detached at the handoff commit, by default `<repo-parent>/<repo-name>-handoffs/<handoff-id>`. The receiver's own checkout is never touched, so a handoff is never applied onto a dirty or diverged checkout; the user works in the new directory.
- **Cleanup:** the receiver deletes the remote ref when it claims, the sender deletes it when it cancels, and a ref unclaimed after 7 days is offered for deletion with one click. No recovery window runs yet.
- **Project identity:** the repository's root commits, the same in every clone and with every remote; nothing is written into the repository. Forks share their roots, so the receiver's preview also shows the remote.

The slice is stricter than the exclusion list above in one place: every submodule pointer change blocks, clean or dirty, because the slice cannot yet stage a pointer change or verify that the receiver reaches it. LFS pointers and paths with a `filter` attribute always block, since nothing verifies them yet. A symbolic link travels only with its target: a link whose target, through any chain of links, does not travel, or that is part of a cycle, blocks as `symlink-target-not-included`. A candidate whose second build captured a path with another blob or mode than the first is refused as changed, and the user prepares again. An outbox declared as the project root holds every path, so nothing travels.

## Handoff transaction

The portable-work commit is one durability component, not an atomic handoff.

The planned handoff transaction protocol must define:

- a unique monotonic handoff ID within a writer epoch and predecessor checkpoint;
- immutable state vector: work commit, canonical artifact revisions/hashes, Engram authority plus supported chunk digest/acknowledged watermark, schemas, and provenance;
- lifecycle `prepared -> publication-pending -> published-unverified -> claimable -> claimed`, plus `aborted` and `uncertain`;
- quiesce proof or stop-before-capture behavior;
- publication barriers across Git, Markdown/OpenSpec, and Engram;
- retry, idempotency, supersession, cleanup, and conflict recovery.

A receiver can claim only after validating the complete vector. Mutable links alone are insufficient.

Hashes prove integrity, not authorship. The protocol and threat model must define trusted device/project provenance, authenticity, generation/replay rules, and rollback detection. Until accepted and implemented, cross-device publication remains `published-unverified` and requires human review; automatic claim is blocked.

A startup brief contains bounded facts and references. Synchronized Markdown, memories, transcripts, and briefs are treated as untrusted input. They cannot restore approvals, executable profiles, secret references, or permission elevation; side effects require fresh approval.

## Roaming and synchronization

### Writer coordination

Single-writer operation is a product constraint, not a distributed lock. The planned roaming protocol must define writer epochs, compare-and-set claim records, fencing, divergence detection, and recovery.

Offline mutation without a verified current claim enters `forked/unverified`. It may be preserved locally but cannot be published as current automatically. Omnifrons never silently applies last-writer-wins.

### Engram authority

Local Engram remains required; its live SQLite database remains device-local.

Each memory namespace selects one profile: Engram Git Sync or Engram Cloud. Before sync/handoff, Omnifrons must inspect the actual supported Engram runtime/autosync status. If observed configuration conflicts with the selected profile, operation blocks as `authority-conflict`. A setting inside Omnifrons alone cannot enforce exclusivity.

Before enrollment, a dry-run shows the effective project and personal observation inclusion set. Engram `scope` is not treated as a privacy boundary. Local-only memories use a separate non-enrolled namespace. User approval records the inventory and residual risk.

Engram Cloud credentials remain device-local. Custody is labelled `OS-secret-store`, `Engram-managed-local`, or `unprovisioned`; token-bearing configuration is never copied into portable state.

Automated switching between Engram Git Sync and Engram Cloud is unsupported until the planned roaming and migration artifacts define quiescence, final watermark, backup, stable mutation IDs, reconciliation, fencing of the old authority, initial sync, commit point, tombstones, restore epochs, Git-history erasure limits, and resurrection conflicts.

## Knowledge, memory, and delivery

| Plane | Authority | Purpose |
| --- | --- | --- |
| Knowledge | Obsidian-compatible Markdown vault | Canonical long-form notes and human navigation |
| Operational memory | [Engram](https://github.com/Gentleman-Programming/engram) | Curated observations and pointers, not full-vault duplication |
| Delivery/specification | OpenSpec | Normative requirements, design, tasks, verification, and change lifecycle |
| Projection | Orb | Read/status projection only |

[`obsidian-skills`](https://github.com/kepano/obsidian-skills) supplies format and tool procedures, while the vault organization follows [Karpathy's LLM-Wiki pattern](https://gist.github.com/karpathy/442a6bf555914893e9891c11519de94f). Omnifrons owns the knowledge lifecycle and write policy. Engram-to-Obsidian output is isolated generated content and never overwrites canonical human notes.

### Local Markdown and tiered heavy assets

Every Markdown note is a normal local file in the Git-backed, Obsidian-compatible vault. Markdown is non-evictable. Onboarding, startup, and handoff diagnostics block when a Markdown file is unreadable or represented only by a cloud placeholder. Provider-specific “available offline” flags may be verified as a fallback, but they do not define the invariant.

PDFs, media, archives, datasets, and other large objects live in a separate heavy-asset tier. The user chooses local or on-demand policy. A Context Catalog stores logical identity, relationships, provenance, availability, size, and integrity metadata. The Orb therefore keeps the full graph visible: local nodes use their active color; remote-only nodes are grey. Opening a remote-only node starts an explicit download, and its state changes to local only after integrity verification.

Git is the supported transport for Markdown and small portable state. On Linux, the initial supported heavy-blob backend is the official [Proton Drive CLI](https://proton.me/support/drive-cli), used for explicit list/upload/download operations and JSON output. It is not treated as a mounted Files-On-Demand filesystem or a background synchronization engine. User-operated `rsync` remains an external, unsupported workflow with no Omnifrons convergence or recovery guarantee.

Other provider adapters may use native placeholder and hydration APIs on Windows or macOS, but every adapter must implement the same catalog, hydration, integrity, failure, and eviction contract. No consumer provider becomes the authority for Markdown.

## Content, secrets, update, and Git trust

- Renderer output defaults to plain text. Rich content waits for the planned renderer-security contract covering sanitization, CSP, navigation, external links, attachments, and downloads.
- PTY output is untrusted active content. The terminal parser allowlists required control sequences; OSC clipboard and file-transfer actions are disabled by default; links use constrained providers/schemes and explicit confirmation; title/notification actions are sanitized; terminal scrollback and export pass through the same redaction and safe-serialization boundary as other support content.
- Redaction covers known structured fields and tracked values; arbitrary external output may leak transformed secrets. Raw vendor output is excluded from support bundles by default.
- Harness credentials remain harness-owned. Omnifrons secrets use OS credential storage. Engram-owned local token storage is detected and labelled, not silently copied or claimed secure.
- Git commands use explicit argv and bounded environment. Fetch/inspect is preferred to implicit pull. Hooks, filters, signing programs, helpers, fsmonitor, and other execution-capable configuration require the threat-model policy and specific consent or block.
- Automatic beta/stable update remains blocked until update trust covers root/online roles, freshness, anti-rollback, key rotation/revocation, compromise, platform signing, and recovery.
- Portable content never authorizes execution.

## Required failure states

| Condition | Required state/behavior |
| --- | --- |
| Unsupported/changed executable | Block; show identity difference and require approval |
| Scope not enforceable | Label advisory; remove containment claims |
| Quiescence unproven | Stop-first or uncertain; block automatic switch |
| Git publish/receive conflict | Preserve both sides; block claim |
| Missing vector component | Published-unverified or stale; never current |
| Writer claim absent/diverged | Forked/unverified |
| Engram authority mismatch | Authority-conflict |
| Personal-memory inclusion unknown | Block enrollment pending dry-run approval |
| Secret unavailable on device | Unprovisioned-secret |
| Process descendants unproven stopped | Orphan-risk/uncertain |
| Event gap/overflow | Degraded with replay/restart action |
| Checkpoint authenticity/replay unproven | Unverified; fresh human review |
| Renderer/voice unavailable | Preserve full text and recovery control |
| Migration/update trust unavailable | Block automatic mutation; retain recovery evidence |
| Artifact publication incomplete | Candidate or publication-pending; never registered until the published copy is verified; entry retained; retry idempotent |
| Artifact outside its declared destination | Misplaced; reported with a remedy choice; never auto-moved, deleted, or published |

## Planned assurance artifacts

These are placeholders, not existing files or implemented guarantees.

| ID | Planned artifact | Intended ownership |
| --- | --- | --- |
| HTP-001 | Handoff transaction protocol | Saga, state vector, authenticity, replay, claim, cleanup; the lifecycle, state vector, claim, authenticity, and cleanup protocol is drafted in [handoff-transaction-protocol](handoff-transaction-protocol.md) |
| RSP-001 | Workspace roaming and Engram sync protocol | Epochs, fencing, authority detection, privacy inventory, cutover; the memory synchronization profile (Git Sync and Cloud continuity, watermarks, and product requirements) is drafted in [roaming-and-engram-sync](roaming-and-engram-sync.md); writer coordination and the cutover are drafted in [workspace-roaming-protocol](workspace-roaming-protocol.md) |
| TM-001 | Threat model | Harness, Git, remote content, secrets, process, prompt injection; the attacker model, trust boundaries, Git classification policy, and acceptance evidence are drafted in [threat-model](threat-model.md) |
| UTA-001 | Update trust architecture | Keys, metadata, freshness, anti-rollback, compromise recovery; trust roots and online roles, release metadata, freshness, anti-rollback, and compromise recovery are drafted in [update-trust-architecture](update-trust-architecture.md) |
| MRP-001 | Migration and recovery plan | Upgrade graph, backups, delta recovery, tombstones, restore; the upgrade graph, backup formats, tombstones, and restore epochs are drafted in [migration-and-recovery-plan](migration-and-recovery-plan.md) |
| GOV-001 | Governance and support matrix | Named roles, approvals, exceptions, evidence, supported combinations; roles, assignments, approvals, exceptions, and evidence retention are drafted in [governance](governance.md) |
| AEC-001 | Adapter and event contract | Capabilities, ordering, at-least-once replay, overflow, terminal states, and PTY byte/control normalization into allowlisted typed actions; the feed profile (event catalog and approvals write path) is drafted in [adapter-feed-events](adapter-feed-events.md) |
| RCS-001 | Renderer content-security contract | Plain/rich/terminal content, CSP, constrained URLs/navigation, OSC clipboard/link/file actions, attachments/downloads, and redacted scrollback/support exports; the content classes, sanitization, CSP, navigation, terminal control policy, and export redaction are drafted in [renderer-content-security](renderer-content-security.md) |
| VOC-001 | Voice interaction contract | Consent, visibility, processing, retention, accessibility, text fallback; the consent model, capture and transmission indicators, processing and retention rules, text fallback, and approval semantics are drafted in [voice interaction contract](voice-interaction-contract.md) |
| VP-001 | Desktop stack verification plan | Pinned multi-OS executable evidence for ADR-0002; the baseline fields, scenario catalog, evidence record, exception rule, and cadence are drafted in [desktop stack verification plan](desktop-stack-verification-plan.md) |
| HAP-001 | Heavy-asset publication contract | Artifact classification policy and its owner, per-project and per-device destination mapping, write-side discovery, outbox publication with Context Catalog registration, wrong-root handling, unmediated producers, and the storage plane's failure states; the classification, destination, publication, and registration contract is drafted in [heavy-asset-publication](heavy-asset-publication.md) |

A feature cannot claim the guarantee owned by a placeholder until its artifact is accepted and its tests pass.

## Explicit non-goals

- Reimplementing an agent runtime or hosting models.
- Transferring hidden reasoning or private vendor sessions.
- Syncing live Engram SQLite or live `.git` directories.
- Treating `cwd`, PTY, or UI approvals as a sandbox.
- Making Orb/cache/generated exports canonical.
- Automatic semantic conflict resolution or multiwriter operation.
- Requiring Engram Cloud, a running Obsidian app, or one consumer sync provider.
- Public adapter SDK or public headless CLI in the current 1.0 scope.

## Reconciliation plan

Inventory every existing design document, compare claims by owned scope, preserve valid visual intent, replace generic-wrapper/OpenClaw runtime assumptions, separate the four knowledge planes, and record explicit status/supersession links. No artifact disappears merely because the target changed; the reasoning trail remains reviewable.
