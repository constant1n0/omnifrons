# Workspace Roaming and Engram Sync Protocol

**Document role:** Workspace roaming and Engram memory synchronization protocol (RSP-001)  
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

This document drafts the **memory synchronization profile** of the planned workspace roaming and Engram sync protocol (RSP-001): how the memory plane stays continuous across devices under each supported Engram sync profile, what a device may truthfully claim about its memory, and which product behaviors make that claim observable. Workspace writer coordination — writer epochs, compare-and-set claim records, fencing of workspace writers, divergence detection, and recovery — and the Git Sync to Cloud cutover are drafted in the [workspace roaming protocol](workspace-roaming-protocol.md) (RSP-001 core). The [target architecture](target-architecture.md) governs any conflict; the handoff lifecycle and state vector remain owned by the [handoff transaction protocol](handoff-transaction-protocol.md) (HTP-001); presentation is owned by the [Context Orb specification](context-orb.md).

## Purpose and scope

RSP-001 governs continuity of the **memory plane**: the curated observations and pointers Engram holds for a memory namespace, and whether a given device holds the same set the namespace's authority holds.

In scope:

- detection and labelling of the sync profile a namespace actually uses;
- the publish/receive protocol per profile and what "current" means under each;
- watermarks, staleness, failure states, and their mapping to the public state vocabulary;
- credential custody rules for the Cloud profile;
- product requirements that make replication observable.

Out of scope:

- the knowledge plane — always-local Markdown and tiered heavy assets are decided by [ADR-0003](adr/0003-local-markdown-and-tiered-assets.md);
- the delivery plane — OpenSpec content travels with the workspace through Git;
- roaming the live Engram SQLite database — it is device-local and never a roaming payload (invariant 3, explicit non-goal);
- requiring Engram Cloud — local Engram remains required, Cloud remains optional, and Git Sync is the default profile;
- Engram database internals — only supported CLI/MCP contracts are used.

## Problem statement

A maintainer works on a laptop through the night and pushes the resulting Git commits. The Engram observations recorded during that session stay on the laptop: the namespace is configured for the Cloud profile, but replication is manual, and no device has autosync enabled. The next morning a workstation pulls the commits and has the code, but no memory of the decisions behind it. Engram's own status commands could have proven the gap — the acknowledged watermark had not moved, and the workstation reported zero pending imports — but nothing in the product surfaced it. Recovery needed a manual push on the laptop, a manual import on the workstation, and, to prevent a repeat, a supervised daemon with autosync on each device.

Nothing failed. Every command behaved as documented. The gap existed because the product assumed memory follows the workspace, when the two planes have different transports, different authorities, and different watermarks.

The principle this yields, binding for everything below: **replication is never assumed; it is observed.** A device MUST NOT present a memory namespace as current unless a watermark read from a supported Engram surface proves it. Absence of evidence is `uncertain`, never "in sync".

## Definitions

| Term | Meaning |
| --- | --- |
| Device | One installation of Omnifrons with its own local Engram store. Device identity is device-local and is never derived from synchronized content. |
| Memory namespace | One Engram project: the unit of enrollment, export, import, and authority. A context scope's memory binding names exactly one namespace. |
| Sync profile | The mechanism through which a namespace replicates: Engram Git Sync or Engram Cloud. A namespace selects exactly one; the selection is observed from the Engram runtime, never trusted from an Omnifrons setting alone. |
| Chunk | An immutable, content-hashed (SHA-256 prefix), gzipped JSONL export of new memories written under `.engram/chunks/` in the memory repository. Chunks are append-only and never rewritten. |
| Manifest | `.engram/manifest.json`, the index of chunks a memory repository carries. |
| Watermark | The evidence of replication position. Git Sync: the set of chunk digests published in the manifest (publish side) and imported locally (receive side). Cloud: per-target sequence positions that this document names `enqueued` (written locally), `acknowledged` (confirmed received by the server), and `pulled` (received locally from the server). These are RSP-001 names for positions the Engram runtime keeps per sync target in its current implementation; they MUST be read through a supported Engram surface, never from its database schema. |
| Target | One replication endpoint of a namespace on a device: the memory repository under Git Sync, one enrolled server under Cloud. Watermarks are kept per target; invariant 7 requires that exactly one target is the active authority. |
| Authority | The single observed active sync authority for a namespace (invariant 7): the memory repository under Git Sync, the enrolled server under Cloud. |
| Quiescence | No in-flight mutation of the namespace on the device: no harness session writing memories, no export or autosync push in progress. |
| Fencing | Preventing a previous authority or writer from accepting mutations after a cutover. Required before any profile switch; not drafted here. |
| Continuity | A device's per-namespace verdict on whether its memory equals the authority's, computed only from watermarks. |
| Posture | Whether continuity is maintained continuously (supervised autosync), manually (user-run publish/receive), or is degraded (a continuous posture is claimed but its preconditions are not observed). |

Engram stores timestamps in UTC; the product compares in UTC and renders local time with the zone visible.

## Profile A — Engram Git Sync

The default profile. No server is involved; the transport is a Git repository designated as the **memory repository** for the namespace.

### Operational protocol

| Step | Where | What happens | Who runs it |
| --- | --- | --- | --- |
| Publish | Source device | `engram sync --project <name>` exports memories not yet exported as one new chunk under `.engram/chunks/` and updates `.engram/manifest.json` | User, or a scheduler the user configured |
| Transport | Memory repository | The chunk and manifest are committed and pushed to the memory repository's remote | User, or a scheduler the user configured |
| Receive | Receiving device | The memory repository is pulled; `engram sync --import` imports every manifest chunk not yet imported | User, or a scheduler the user configured |
| Verify | Any device | `engram sync --status` reports local versus remote chunk counts and pending imports | Omnifrons, on read |

Omnifrons MAY propose any of the first three steps and MAY run them on explicit user action. It MUST NOT run them silently and MUST NOT run them on a schedule the user did not configure: the system proposes, the user disposes.

### Invariants

- Chunks are append-only and immutable; a chunk digest identifies its content, so importing the same chunk twice is idempotent.
- Each device writes its own chunks. Concurrent devices add files rather than editing shared ones, so chunk files never merge-conflict. The manifest is the one shared file; an unresolved manifest merge conflict is `conflicted` and blocks receive until a human resolves it.
- The memory repository is never the public product repository. If the project's repository is public, the namespace MUST use a separate private repository.
- `<private>…</private>` spans are stripped by Engram before storage and therefore never enter a chunk. Engram `scope` is not a privacy boundary; the enrollment dry-run remains the inclusion-set check.

### What "current" means

A device is `current` for a Git Sync namespace only when both hold:

1. every chunk listed in the manifest at the fetched remote head has been imported locally (pending imports = 0), and
2. the local export watermark is published: the newest local observation has been exported into a chunk that is present in the manifest at the remote head.

Condition 2 cannot be read from Engram alone. Omnifrons records the export watermark when it runs publish on the user's behalf; when publish ran outside the product, the export watermark is `uncertain` until the next product-run publish or an explicit user confirmation.

### Staleness and failure detection

| Observation | Continuity | Notes |
| --- | --- | --- |
| Pending imports > 0 | `stale` | Receive proposal offered |
| Local observations newer than the export watermark | `publication-pending` | Publish proposal offered |
| Remote unreachable | `offline` | Last known watermark shown with its age |
| Manifest merge conflict | `conflicted` | Receive blocked; both sides preserved |
| `engram sync --status` fails or the CLI is absent | `uncertain` | Never rendered as current |
| Memory repository remote observed as public | `authority-conflict` | Publish blocked pending human decision |

### Pre-alpha implementation status

Profile A is delivered for the pre-alpha, on Linux only, in two deliveries. Delivery 1 observes (R1-R3, R11) and gates a claim while this device is `stale`. Delivery 2 adds the user-run Publish (R5, R10, R12) and the handoff's watermark: Publish exports with `engram sync --project`, records the export in the device-local ledger, then commits `.engram` and pushes the memory repository's current branch, never forced, and a fresh reading follows it. The handoff carries `current` with its watermark, the sender proposes publishing first when the memory is `publication-pending` (a proposal, never a block), and a configured receiver is refused a claim unless it holds the sender's watermark with nothing pending import (R9, [HTP-001](handoff-transaction-protocol.md)).

**Receive (added 2026-12-22).** The user-run Receive (R5, and R9 on the receiver side) is the mirror of Publish. It is the Memory section's Receive memory button, also offered when a claim is refused with `memory-import-pending`. It runs these steps:

1. It refuses first, as Publish does: not configured, an unapproved or unsupported Engram, a conflicted manifest (D7), the workspace's own repository (R10), or a ledger it cannot open.
2. It fetches the memory repository and fast-forwards its current branch to the fetched upstream head, never a merge or a rewrite. A diverged branch (`memory-diverged`) is refused. So is any local change on a path the pull changes, staged or not, even one that already holds the incoming content, and an ignored file the pull would overwrite (`memory-local-changes`). Nothing moves. The user's merge configuration (autostash, a squash merge option) never changes the pull. A branch ref locked by another Git process, or left locked by a killed one, is `memory-repo-busy`; what the merge had already checked out is taken back. Anything already at a path the pull adds is refused as local changes, and so is any symbolic link on the way to such a path, so nothing is ever written or removed through a link. The one exception is a directory holding nothing but tracked files the pull deletes, or nothing at all: a tracked directory that the pull replaces with a file, or an empty directory, both of which Git accepts. A merge that fails for any other reason, such as a file it cannot write (a read-only folder, a full disk, a locked file), gets the same take-back as a cut-off one: the added paths are removed, the index is switched back, and the pulled paths are rewritten from `HEAD`. The take-back removes an added path only when its content is the blob the pull adds there; a file that holds anything else (one put there meanwhile, or one a killed merge left half-written) stays, and makes the answer `memory-pull-interrupted`. The content is compared after Git's own checkout conversions (`core.autocrlf`, the `text` and `eol` attributes), so a file the merge wrote with CRLF line endings still counts as the merge's. A pulled symbolic link at an added path is left in place and answered `memory-pull-interrupted` (an Engram memory repository holds none). A merge that fails on a lock another Git process holds (`memory-repo-busy`) takes back with the index switch alone and removes no file. If the take-back completes, nothing moved and the answer is `memory-pull-failed`, whatever Git's reason (a read-only folder, a full disk or a file another program holds open are the usual ones). If it cannot complete, the answer is `memory-pull-interrupted`. A pull cut off at its deadline removes the index lock it left, takes back what it wrote, and answers `memory-pull-interrupted` (as does any failed merge whose take-back cannot complete), so the user checks the repository before receiving again. Every `memory-pull-interrupted` carries a typed cause in the application layer (`PullInterruptedCause`: the step that could not complete, such as a switch that failed or could not run, an added file that stays, or a restore that did not finish), which holds no path, Git message or URL; the shell answers every cause with the same code, and the cause is for diagnostics. The lock counts as the cut-off pull's own when three things hold: it appeared during the pull, it was written before the kill, and it is still there, unchanged, two seconds later. Another Git process's brief hold goes away within that time.
3. It checks D7 again on the pulled manifest.
4. It runs `engram sync --import --project <p>` in the memory repository, under six times the quick-call deadline.
5. It records the import in the ledger (R12) and reads the status. Engram answers success also for a chunk file it cannot find, so only a status with nothing pending import confirms the import; otherwise the receive is `memory-import-incomplete`.

After a receive, the user claims again: nothing is chained. A receive cut off at any step leaves the memory repository pulled or as it was, the memory `stale` until a later receive completes it, and never reports success (VP-S17's import row).

**How long a publish proves `current` (decided 2026-12-20).** Condition 2 above cannot be read from Engram, so Omnifrons proves it only at the moment it publishes. A publish stays `current` while the published chunk is in the manifest at the fetched upstream head, nothing is pending import, no agent run has ended on this machine since the publish (a run that ended in the same UTC second as the publish counts as since: timestamps are whole seconds, so it cannot be proven earlier), and at most 24 hours have passed (D1). When a run ends it becomes `publication-pending`, and the panel proposes publishing, never automatically (D2).

**Publications are scoped to their target.** The ledger is device-wide, so every entry records its target: the Engram project and a SHA-256 fingerprint of the memory repository's canonical path (never the path, R12). A reading uses only the newest export of the configured target that proves a publish (`created` or `nothing-new`); a receive or a failure never does. Reconfiguring to another project, or to another repository, therefore reads `uncertain` (`export-unproven`) with no watermark until that target is published, and returning to the first target counts its publish again. An entry that records no target matches none, and compaction keeps that export of every target. A ledger whose last line was cut short (a crash mid-append, or damage) still reads: the unterminated tail is ignored. The next append drops that tail, whatever its length, after copying it to `<ledger>.dropped` beside it (owner-only), so it is not lost silently. Keeping that copy is best effort: when it cannot be written, the tail is dropped anyway, because a ledger that refused every later append would block every publish.

**Every evidence read takes the publish guard.** The Memory status, the handoff's plane and the receiver's reading gather publication evidence under the same slot as Publish, and Receive takes that slot too. While a publish or a receive runs they read without a fetch and never report `current`, and the observation that ends either runs while it still holds the slot.

**Residuals.**

- Memory saved outside Omnifrons after a publish is not detected: no Engram command says when the last memory was saved or how many are not yet exported, so the state reads `current` until a run ends or 24 hours pass.
- The last run end is kept in memory only. After a restart of Omnifrons a publish stays `current` until the next run end or 24 hours, whichever comes first.
- A concurrent external `engram sync` is not serialized with a product-run publish, because Engram takes no lock on `.engram` and rewrites the manifest in place. Omnifrons serializes only its own publishes, and detects the race instead. An export counts only when the manifest is exactly the one read before it plus the chunk it reports, or unchanged when nothing was new. Any other change is `memory-export-concurrent`: the ledger records a failed export and nothing is committed or pushed. The cause is most likely another export, though a manual edit of `.engram` reads the same. The commit is built off the branch, so a refused manifest is never committed at all:
  1. A temporary index holds `HEAD` plus `.engram` as the working tree has it, and the confirmed manifest is checked on exactly that index.
  2. The commit object is made from that index.
  3. The user's index entries for `.engram` are set to it.
  4. The checked-out branch, named, advances only by a compare and swap from the commit it was built on.
  5. The push carries exactly that commit, or, with nothing new, the tip the check ran on, never the branch's tip by then. It goes to the upstream of the branch it was built on, captured with it. A commit another process makes on the branch in between stays local, and a branch checked out in between never redirects the push.

  A refusal leaves no commit and the user's index as it was. A write after the check stays in the working tree. A merge, rebase, cherry-pick or revert in progress, or a conflicted index, is refused with `memory-operation-in-progress`, as `git commit` would refuse it. That check runs first, and again right before the user's index changes, so an operation started while the commit was built is caught too.

  The commit never leaves out what the manifest lists. If the repository's ignore rules match the manifest, or an untracked file under `.engram/chunks/` (a chunk the manifest lists, for example one matching `*.gz`), Publish is refused with `memory-engram-ignored` before anything is staged, and nothing is committed or pushed. A file the repository deliberately ignores elsewhere under `.engram/` (a scratch or lock file) does not refuse and is not committed. A file already tracked under `.engram/` is staged as before, whatever the rules say now.

  Another Git process can interfere in two ways:
  - It holds the index lock: the result is `memory-repo-busy`, with nothing committed.
  - It moves `HEAD` meanwhile: its commit stays, Publish's commit is on no branch, the `.engram` index entries go back to `HEAD`, and the result is `memory-repo-busy`.
  - It checks out another branch meanwhile: the commit lands only on the branch it was built for, named rather than through `HEAD`. The result is `memory-repo-busy`, because a push now would carry the other branch.

  The check compares chunk ids. Omnifrons' evidence (the watermark behind `current` and the receiver's import check) is defined on chunk ids, and Engram only ever appends a manifest entry. A write that rewrote other fields of existing entries is not an export, and is outside what Publish detects. A chunk file the other export left without a manifest entry can still be committed, unreferenced, until a later publish.
- The memory repository's visibility is not verified (R10): Publish is refused when a remote of the memory repository equals a remote of the workspace's repository (`authority-conflict`), and otherwise the Memory section warns that visibility is not verified.
- R10 is never skipped, so a workspace whose remotes cannot be listed blocks Publish with `memory-repo-unusable`. That covers a deleted workspace folder and Git's refusal of a repository owned by another user (its "dubious ownership" check). To recover, restore the folder or mark it safe (`git config --global --add safe.directory <path>`), or pick another workspace; Publish then runs as usual. A workspace that is not a repository has no remotes and does not block. A relative remote is resolved as Git resolves it, in both repositories: against the worktree's top level, also when the folder picked is a subdirectory of it, and against the folder itself outside a worktree (a bare repository, or a folder inside `.git`).
- A handoff previewed before the receiver's record kept the sender's watermark (`sender-watermark`) is previewed again on a configured receiver before it can be claimed (`handoff-not-previewed`). The preview needs the handoff's managed ref on the remote, so a handoff whose ref is already gone cannot be claimed on a configured receiver. This is deliberate and fail-closed: a watermark may have been there, and an unconfigured receiver is not affected. A read of the received record that fails during the gate refuses the claim with `handoff-store-unavailable` and never passes it.
- Overlapping status reads (the run-end read and an open or Refresh) are serialized: the second waits for the first, as long as the first's own deadlines allow. It then reports the fetch the first made while it waited, failed or not. When the first fetched nothing new (it reused an earlier fetch), an open or Refresh fetches for itself and never reports that earlier fetch. Only a running publish reads without a fetch. A fetch that was in flight when a publish completed is not kept. A run that ends during a publish is proposed for once that publish settles and the status is read again. If that read fails, publishing is proposed anyway.
- An external `engram sync --import`, or a `git pull` of the memory repository, that runs during a Receive is not serialized with it. Receive's pull is refused with `memory-repo-busy` when the branch or its upstream moved meanwhile, and Engram's import skips chunks already imported, so receiving again completes it.
- A ledger that holds a receive's entries (`imported`, `nothing-to-import`) cannot be read by a build from before Receive, which takes an unknown outcome as a corrupt ledger. After a downgrade the memory therefore reads `uncertain` (`export-unproven`) whatever is published, until the newer build is back.
- Which process holds an index lock found after a pull was cut off is inferred, never proven. Another Git process that takes the lock while the pull is still running and keeps it past the two-second grace would have its lock removed.
- A pull whose branch could not move is taken back only after `HEAD` is checked again. Another Git process that moves the branch between that check and the take-back is not serialized with it. A take-back that fails (its index lock taken meanwhile, or a file it cannot rewrite) may leave pulled changes checked out on the unmoved branch, and is reported as `memory-pull-interrupted`, never as nothing changed. A lock left by a Git process that stopped answers `memory-repo-busy` until the file is removed, and the message says so.
- Sync now, the `alert.raised` channel (R4), Cloud (R6, R7) and profile switching (R8) are not implemented.

### Automation posture

Git Sync has no built-in scheduler. Its posture is `manual`; Omnifrons does not detect an external scheduler and reports `manual` regardless of one. Whether the product should offer its own scheduler is open decision D2.

## Profile B — Engram Cloud

An optional self-hosted replication server. Nothing in this profile changes the rule that the live SQLite database is device-local.

### Enrollment and explicit replication

- Each namespace is enrolled on each device separately with `engram cloud enroll <project>`. The server URL is configured per device with `engram cloud config --server <url>`, which persists it in `~/.engram/cloud.json`; neither the enrollment nor the URL is portable.
- Explicit push is `engram sync --cloud --project <name>`; explicit pull is `engram sync --import --cloud --project <name>`. Both are manual by default.
- Per-device sync state exposes, per target, the sequence positions RSP-001 calls `enqueued`, `acknowledged`, and `pulled` (see Definitions).
- Enrollment governs push only. A device pushes exactly the namespaces it has enrolled; nothing more. Pull is governed entirely by the server's own project allowlist, not by any device's enrollment: when that allowlist has no restriction, every device authenticated with the same credential pulls every namespace any device has ever pushed, regardless of that device's own scope roots or enrollment. Scope roots (R14) and enrollment (R13) are therefore an upload boundary; RSP-001 does not currently define a download boundary, because the Engram versions this profile is checked against expose no per-device pull filter — only a server-wide allowlist. A deployment that wants Cloud to behave as several isolated pools, rather than one shared memory pool across every device holding the credential, needs a server-side allowlist per credential, which is not available today (see D8).

### Continuous posture

A device MAY claim posture `continuous` for a Cloud namespace only when all of the following are observed:

1. the local daemon (`engram serve`) is running under a per-user supervisor, for example a systemd user unit or a launchd agent — agent plugins do not start it;
2. the daemon started with `ENGRAM_CLOUD_AUTOSYNC=1`, `ENGRAM_CLOUD_TOKEN`, and `ENGRAM_CLOUD_SERVER` in its environment — a missing token or server disables autosync with an error;
3. the namespace is enrolled on the device — autosync covers every enrolled namespace on that device, and only those.

If any condition is not observed, posture is `degraded`, not `manual`: the device claimed continuity and cannot prove it.

### Credential custody

The bearer token is supplied through the daemon's environment at runtime and is device-local. It MUST be read from a mode `0600` environment file owned by the user, and MUST NOT appear in the unit or plist definition, in any Omnifrons setting, in portable state, in a checkpoint or startup brief, or in a support bundle. Custody is labelled `OS-secret-store`, `Engram-managed-local`, or `unprovisioned` per the target architecture; Omnifrons detects and labels, never copies.

### Phases and reason codes

| Engram phase | Posture | Continuity contribution |
| --- | --- | --- |
| `idle`, `healthy` | `continuous` | From watermarks only |
| `pushing` | `continuous` | `publication-pending` until acknowledged |
| `pulling` | `continuous` | `stale` until pulled reaches the server head |
| `push_failed`, `pull_failed` | `continuous` | By reason code below |
| `backoff` | `continuous` | The last failure's state persists, labelled retrying |
| `disabled` | `degraded` | From the last read watermarks; age shown |

| Reason code | Continuity | Required behavior |
| --- | --- | --- |
| `transport_failed` | `offline` | Last acknowledged watermark and its age shown |
| `auth_required` | `unprovisioned-secret` | Custody label shown; no token entry inside Omnifrons |
| `policy_forbidden` | `failed` | Server policy shown verbatim; human review |
| `internal_error` | `uncertain` | Diagnostics captured; never rendered as current |
| `upgrade_paused` | posture `degraded` | Continuity from the last watermarks; age shown |

### What "current" means

A device is `current` for a Cloud namespace only when `acknowledged` equals `enqueued` (everything written here has been confirmed by the server) and `pulled` equals the server head for that namespace (everything the server holds is here). A `healthy` phase alone is not currency; the watermarks are.

### Multiple instances

Sync health models multiple control-plane instances per plane first-class. Two servers, or a server and a memory repository, observed for one namespace is `authority-conflict`, unchanged from the target architecture: operation blocks until the user resolves which authority is active.

## Product requirements

Each requirement is an acceptance gate with a testable condition.

| ID | Requirement |
| --- | --- |
| RSP-001-R1 | Omnifrons MUST detect the sync profile of each memory namespace from the supported Engram runtime (enrollment state, cloud configuration, memory repository presence) and label it per namespace. A profile selected in Omnifrons settings that disagrees with the observed profile is `authority-conflict`. |
| RSP-001-R2 | Omnifrons MUST read per-device watermarks and the time of the last replication for each namespace through supported Engram surfaces, labelling the source. When the read fails, continuity is `uncertain`. |
| RSP-001-R3 | The Sync health gadget MUST show continuity and posture per namespace per device, and `sync.state` (plane `memory`) MUST carry the same values; `handoff.state` MUST carry the watermark gate result from R9. `uncertain` is carried verbatim; `current` is emitted only with the proving watermark attached. |
| RSP-001-R4 | Omnifrons MUST raise a staleness warning when `publication-pending` or `stale` persists beyond the threshold in D1, emitted as `alert.raised` so it reaches out-of-band channels. |
| RSP-001-R5 | Omnifrons MAY offer "Publish memory", "Receive memory", and "Sync now" actions. Each runs only on explicit user action, invokes the supported Engram CLI with explicit argv and a bounded environment, and reports the resulting watermark. None runs silently or on a product-initiated schedule. |
| RSP-001-R6 | Omnifrons MUST NOT store, copy, display, or roam Engram Cloud tokens. Token-bearing configuration is detected and labelled; absence is `unprovisioned-secret`. |
| RSP-001-R7 | For a Cloud namespace, Omnifrons MUST detect an absent daemon or disabled autosync and report posture `degraded`. It MUST NOT silently relabel the namespace as `manual`, and it SHOULD offer the supervision steps as a proposal. |
| RSP-001-R8 | Omnifrons MUST refuse automated switching between profiles. An externally changed profile renders as `authority-conflict` with the previous authority shown, until the cutover artifact under follow-up is accepted. |
| RSP-001-R9 | The handoff claim checklist MUST include "memory watermark acknowledged". The publishing device MUST NOT advance past `publication-pending` while the namespace's acknowledged (Cloud) or published (Git Sync) watermark is behind the state vector, and the receiving device MUST NOT claim while its pulled (Cloud) or imported (Git Sync) watermark is behind the vector. |
| RSP-001-R10 | Before proposing a Git Sync publish, Omnifrons MUST verify that the memory repository's remote is not the public product repository and MUST warn on any remote whose visibility cannot be verified. |
| RSP-001-R11 | Continuity MUST be computed per namespace and per device. No aggregate "all synced" indicator may hide a namespace that is not `current`. |
| RSP-001-R12 | Every product-run publish, receive, or sync MUST be recorded in a device-local, reconstructible ledger: command, outcome, watermark before and after, and UTC time. The outcome is one token decided from the command's exit status and its answer: `created` or `nothing-new` for an export, only for an exit status of 0 with the documented answer, which the manifest confirms; `imported` or `nothing-to-import` for a receive's import, only for an exit status of 0 with the documented answer, which a status read with nothing pending import confirms; `failed` for anything else (a non-zero exit, a command that could not run or outlived its deadline, an answer the manifest or the status does not confirm). A receive is recorded when its import runs; one stopped before it (at the fetch or the pull) records nothing, as a publish stopped before its export does. Only an export's `created` or `nothing-new` is evidence of a publish. The ledger is machine-local and never a roaming payload. |
| RSP-001-R13 | **Registered scopes imply enrollment.** When a context scope carrying an agent binding is registered on a device (its knowledge root, memory binding, and agent binding as defined in the [Context Orb specification](context-orb.md)), Omnifrons MUST ensure the namespace named by that scope's memory binding is enrolled for the selected sync profile on that device: Cloud, `engram cloud enroll <project>`; Git Sync, inclusion in publish and receive. Registering the scope is the explicit user action that authorizes this enrollment under R5 and Profile A; the registration flow MUST state that enrollment follows, and no further per-action confirmation is required. Enrollment is not optional per user; the only way to stop enrolling a registered scope's namespace is to remove the scope. Omnifrons MUST verify enrollment on every start and MUST report a missing enrollment as posture `degraded` with a repair proposal. Omnifrons MUST NOT enroll a namespace that is not bound to a registered scope — incidental projects created by running a harness elsewhere stay out of scope — and MUST surface such out-of-scope activity when the Engram runtime reports it as blocking replication: background replication acknowledges only the mutations it pushes, so pending mutations of un-enrolled namespaces stay pending and, whenever they are the only pending mutations on the device, the pull step is skipped until they are enrolled, acknowledged as local-only, or removed. |
| RSP-001-R14 | **Scope roots.** A device MAY declare memory scope roots (directories under which namespaces are eligible for replication) and a require-git rule (only namespaces backed by a Git repository are eligible). Omnifrons MUST treat the namespace of a registered scope as always in scope regardless of roots, and MUST NOT silently replicate a namespace outside the roots. |

## Signal mapping

The public vocabulary column uses the states in the [compatibility policy](versioning-and-compatibility.md) plus the target architecture's required failure states.

| Engram signal | RSP-001 state | Public vocabulary | User-facing consequence |
| --- | --- | --- | --- |
| Git: pending imports = 0 and export watermark published | `current` | `current` (D5) | Namespace shown current with watermark and age |
| Git: pending imports > 0 | `stale` | `stale` | Receive proposal; handoff claim blocked |
| Git: unexported local observations | `publication-pending` | `publication-pending` | Publish proposal; handoff publication blocked |
| Git: remote unreachable | `offline` | `offline` | Last watermark shown with age |
| Git: manifest merge conflict | `conflicted` | `conflicted` | Receive blocked; both sides preserved |
| Git: status unreadable | `uncertain` | `uncertain` | Never current; diagnostics |
| Cloud: acknowledged = enqueued and pulled = server head | `current` | `current` (D5) | As above |
| Cloud: acknowledged < enqueued | `publication-pending` | `publication-pending` | Sync-now proposal; handoff publication blocked |
| Cloud: pulled < server head | `stale` | `stale` | Sync-now proposal; handoff claim blocked |
| Cloud: `transport_failed` | `offline` | `offline` | Last watermark shown with age |
| Cloud: `auth_required` | `unprovisioned-secret` | `unprovisioned-secret` | Custody label; no in-product token entry |
| Cloud: `policy_forbidden` | `failed` | `failed` | Policy shown; human review |
| Cloud: `internal_error` | `uncertain` | `uncertain` | Never current; diagnostics |
| Cloud: daemon absent or phase `disabled` | `uncertain` (posture `degraded`) | `uncertain` | Supervision proposal; continuity claim withdrawn until a watermark is read |
| Either: local observations written while `stale` | `forked` | `forked` | Preserved locally, unioned on receive; handoff claim blocked until both watermarks are current |
| Either: two authorities observed | `authority-conflict` | `authority-conflict` | Operation blocked pending human resolution |
| Either: observed profile disagrees with the selected one | `authority-conflict` | `authority-conflict` | As above |

## Open decisions

On 2026-12-17 the owner selected Profile A (Git Sync) as the pre-alpha profile, and accepted the default proposals of D1, D2, D5 and D7 as decided; they are marked in the table. The other rows stay open. The Engram binary is pinned and approved the way the Proton Drive binary is: the user picks it, Omnifrons checks that it is Engram, and only the approved SHA-256 fingerprint is ever run. The supported range is Engram 3.7.x; any other version reads as `uncertain` with reason `engram-version-unsupported`.

| ID | Question | Options | Default proposal |
| --- | --- | --- | --- |
| D1 (decided 2026-12-17) | Staleness threshold | Fixed interval; per-posture interval; session-boundary trigger | `continuous`: 15 minutes past the last acknowledged replication while newer observations exist; `manual`: at session end and at handoff preparation, plus 24 hours; shared with the Orb specification's staleness decision |
| D2 (decided 2026-12-17) | Product-run scheduler for Git Sync | None (external only); opt-in product scheduler with explicit interval; session-end proposal | Opt-in scheduler deferred; a session-end proposal ("publish memory now?") ships first |
| D3 | Does a Cloud namespace require autosync to be labelled `continuous`? | Yes; no, manual sync within D1 counts | Yes — `continuous` is a claim about the future, and only a supervised daemon can make it |
| D4 | Treatment of Cloud devices with autosync disabled | `degraded`; `manual`; block | `degraded` with a supervision proposal; never silent `manual` |
| D5 (decided 2026-12-17) | Is `current` added to the public state vocabulary? | Add `current`; express as absence of pending/stale states | Add `current`, emitted only with a proving watermark; rides the compatibility policy |
| D6 | Secret-detection heuristics for chunks before publish | None (rely on `<private>`); known-pattern scan with warning; block on detection | Known-pattern scan with warning before the publish proposal; detection cannot prove absence and residual risk is disclosed |
| D7 (decided 2026-12-17) | Handling of a manifest merge conflict | Block for human resolution; product-assisted union | Block for human resolution; union tooling deferred |
| D8 | Cloud pull scope, given enrollment governs push only | One shared memory pool per credential (accept, no warning); the same, with a one-time warning when the server allowlist has no restriction; per-device pull scoping (needs an upstream server-side allowlist per credential, not available today) | One shared memory pool per credential, accepted without a warning — the owner was asked directly and chose it. Revisit if Engram ever exposes a per-device or per-credential pull filter. |

## Acceptance evidence and follow-up

- Conformance tests MUST cover profile detection, watermark reading under both profiles, every row of the signal mapping, the `degraded` posture, token non-custody, refusal of profile switching, the handoff watermark gate, enrollment of every registered scope's namespace on start (R13), and non-enrollment of namespaces outside the declared scope roots (R14).
- Reproducing the problem statement — a session on one device, a Git push, no memory replication — MUST render `publication-pending` on the source device and `stale` on the receiving device, and MUST block the handoff claim.
- Debt, not drafted here — Omnifrons-native autosync onboarding. This profile only detects the continuous posture and proposes it (R7, D3, D4); nothing in the product provisions it for a user. Missing for every user: a per-device supervisor for the Engram daemon with the three autosync variables loaded from a device-local credential file, enrollment of registered scopes on start (R13), and a supported way to keep out-of-scope activity local-only without blocking replication. The last item depends on Engram exposing a supported surface for acknowledging un-enrolled pending mutations; until then any implementation would have to touch Engram's database directly, which this profile forbids. Device tooling used by maintainers to reach that posture by hand is operations, not product code, and does not discharge this item.
- Workspace writer epochs, compare-and-set claim records, fencing, divergence detection, recovery, and the Git Sync to Cloud cutover are drafted in the [workspace roaming protocol](workspace-roaming-protocol.md) (RSP-001 core).

## Engram upstream tracking

RSP-001 depends on Engram runtime behavior that changes between releases. A later major line may, for example, add a mutation disposition state and a store-level helper that acknowledges un-enrolled pending mutations, neither of which the line this draft was checked against provides (see References); such a change alters what R13 can observe and repair. Therefore:

- Omnifrons MUST declare the supported Engram version range per release, under the [compatibility policy](versioning-and-compatibility.md) (Engram runtime compatibility).
- Omnifrons MUST isolate every schema-dependent or version-dependent Engram behavior behind a single adapter; product code outside it sees RSP-001 states only.
- Omnifrons MUST re-validate this profile against each new Engram minor or major release before declaring that release supported; until then the release is `detected`, not `supported`, and continuity read through it is `uncertain`.
- Omnifrons MUST NOT read Engram's SQLite schema from product code; only supported CLI/API surfaces are used, as the Watermark definition already requires.

## Related contracts

- [Target architecture](target-architecture.md) — Engram authority, handoff state vector, required failure states, planned artifacts.
- [Adapter feed event schema](adapter-feed-events.md) — `sync.state` and `handoff.state` events (AEC-001 feed profile).
- [Handoff transaction protocol](handoff-transaction-protocol.md) (HTP-001) — the lifecycle and state vector the watermark gate attaches to.
- [ADR-0002](adr/0002-desktop-technology-stack.md), Engram subsection — supported contracts and credential custody.
- [ADR-0003](adr/0003-local-markdown-and-tiered-assets.md) — knowledge-plane locality, out of scope here.
- [Versioning and compatibility](versioning-and-compatibility.md) — public synchronization states and Engram runtime compatibility.
- [Voice interaction contract](voice-interaction-contract.md) (VOC-001) — a spoken staleness warning or sync proposal follows the same proposal-only and text-fallback rules; drafted, acceptance pending.
- [Governance](governance.md) (GOV-001) — roles, approvals, exceptions, and evidence retention this document's acceptance relies on; drafted, acceptance pending.

## References

- Engram documentation, Git Sync section (`DOCS.md` in the upstream repository, <https://github.com/Gentleman-Programming/engram>) — chunked export/import, content-hashed chunks, manifest, status, and the `<private>` redaction spans.
- Engram documentation, Cloud Autosync section (same source, together with `docs/engram-cloud/README.md`) — enrollment, explicit replication, daemon environment, phases, and reason codes. Statements in this draft were checked against Engram CLI 1.20.0. The Profile A statements were re-checked against Engram CLI 3.7.2 (source tag `v3.7.2`): `engram sync --status` prints plain text in three lines (`Local chunks:`, `Remote chunks:`, `Pending import:`); `.engram` is resolved against the process working directory, so the adapter runs it from the memory repository; and `--status` opens and migrates the local Engram store but writes nothing to the repository.
- [Context Orb specification](context-orb.md) — Sync health gadget and memory binding per context scope.
