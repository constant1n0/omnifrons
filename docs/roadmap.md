# Omnifrons Product Roadmap

**Document role:** Product maturity, sequencing, and promotion evidence  
**Status:** Draft  
**Normative force:** Non-binding; stage requirements are proposed gates, not current guarantees  
**Accountable role:** Project Maintainer  
**Named person:** Unassigned  
**Approver role:** Project Owner  
**Approver named person:** Unassigned  
**Effective date:** None  
**Supersedes:** None  
**Name status:** Selected public name; preliminary screening complete, formal trademark clearance pending

## Authority and reading order

The [target architecture](target-architecture.md) owns boundaries, invariants, terminology, and the registry of planned assurance artifacts. [Versioning and compatibility](versioning-and-compatibility.md) owns public promises. ADRs own decision rationale and approval state. This roadmap owns sequence and promotion evidence; it does not approve an ADR or protocol.

All current artifacts are drafts or proposals. If they conflict with each other or with unreconciled earlier documents, implementation of the disputed behavior is blocked until the conflict is recorded and resolved.

## Maturity, channel, and SemVer mapping

Product maturity, distribution channel, and SemVer are separate axes.

| Maturity stage | Normal channel | SemVer form | Meaning |
| --- | --- | --- | --- |
| Pre-alpha | `nightly` or restricted `alpha` | `0.MINOR.PATCH-pre.N` or isolated nightly build | Architecture and recovery proofs; disposable or backed-up state only. |
| Alpha | `alpha` | `0.MINOR.PATCH` or `0.MINOR.PATCH-alpha.N` | Reproducible internal and technical-pilot use; breaking changes remain possible. |
| Beta | `beta` | `1.0.0-beta.N` | External validation against the intended 1.0 contracts. |
| 1.0 | `stable` | `1.0.0` | First supported compatibility contract. |
| Post-1.0 | `stable`, with optional preview features | `1.MINOR.PATCH` | Backward-compatible evolution; 2.0 only for a necessary contract break. |

A stage changes only after its evidence gate passes. Publishing a build on a channel does not promote product maturity.

## Roadmap principles

- Prove continuity and recovery before adding provider breadth.
- Prefer structured harness protocols; disclose PTY as degraded operation.
- Use `Workspace Git roaming` for portable workspace history and reserve `Engram Git Sync profile` for Engram memory synchronization.
- Keep Engram Cloud optional and give each data plane one observed active sync authority.
- Treat pending, stale, forked, uncertain, and conflicted states as first-class outcomes.
- Add a public extension surface only when its support cost and security model are evidenced.

## Pre-alpha

### Question and risk retired

Can a logical agent resume useful work across two different harnesses and two machines without relying on private vendor sessions or silently losing in-progress work?

### Scope

- Minimal text interaction.
- Two structurally different built-in harness adapters.
- Explicit workspace and active-project scopes with declared enforcement level.
- Checkpoint-and-restart switching with quiesce or an explicit uncertain state.
- Initial portable-work contract: a user-previewed, user-approved handoff commit on an Omnifrons-managed ephemeral Git ref.
- Workspace Git roaming plus one selected Engram synchronization profile.
- An always-local Markdown vault plus a separate user-selected local/on-demand heavy-asset tier; the initial supported Linux blob backend is Proton Drive CLI.
- Drafts and executable proofs for the planned handoff transaction and roaming/sync protocols registered in the target architecture.
- The desktop technology spike governed by ADR-0002 and its [planned verification plan](desktop-stack-verification-plan.md) (VP-001).

### Exit criteria

- The portable-work preview accounts for tracked changes, deletions, selected untracked files, and every excluded or blocked class.
- A disposable handoff commit is published and consumed without changing the user's current branch, index, or intended history.
- A task resumes through a validated state vector on a second machine and through a different built-in adapter.
- Startup diagnostics block if any Markdown file is cloud-only or unreadable; Orb hydration changes a heavy asset to local only after its download is verified.
- Interruptions at prepare, publish, claim, import, switch, and cleanup yield recoverable or explicitly uncertain states, never false completion.
- Dirty submodules, nested repositories, unsupported LFS/binary cases, unresolved secrets, and divergent Git state block automatic handoff.
- ADR-0002 records an accept, remediate, or supersede outcome from reproducible Linux evidence. Windows and macOS evidence is an Alpha exit criterion.

### Workspace handoff slice coverage

The pre-alpha workspace slice ([HTP-001 § Pre-alpha workspace slice](handoff-transaction-protocol.md#pre-alpha-workspace-slice)) implements the initial portable-work contract for the workspace plane. Its automated tests run in CI on development builds; none of this is packaged-build evidence, and no exit criterion has passed its gate.

- **Preview.** The slice's preview accounts for tracked changes, deletions, opted-in untracked and binary files, and every exclusion and block class, with the domain and application tests to match. Its evidence run is still to come.
- **Publish and consume.** An end-to-end test publishes a handoff commit from one clone and claims it into a new worktree of a second clone through a shared upstream; neither checkout's branch, index, or `HEAD` moves. It runs on Unix only, on one machine, against a local upstream reached through a stand-in SSH command.
- **Resume on a second machine through a different adapter.** Partly covered, and not on a second machine. A handoff's state vector (the approved task, the runtime plane with the source adapter and how its run ended, and the memory plane, always `uncertain` with `no-sync-profile`) travels in envelope 1.1, is validated on receipt and again at resume from the kept received ref, and a claimed handoff resumes through a different built-in adapter after the user approves it: the target starts in the claimed worktree, which becomes the active workspace, and the outcome is recorded as `claimed`, `uncertain` or `aborted`. The evidence is tests on one machine with two clones of one project, reached through a stand-in SSH remote ([HTP-001 § Pre-alpha workspace slice](handoff-transaction-protocol.md#pre-alpha-workspace-slice)): an end-to-end test over real Git checks the vector and the brief, and the shell tests cover the spawn, with fakes for the process; no harness was run across two machines, and there is no packaged-build evidence. The memory does not travel, since no sync profile exists, so nothing becomes `claimable` and the claim stays manual. The exit criterion ("A task resumes through a validated state vector on a second machine and through a different built-in adapter") has not passed its gate.
- **Engram synchronization profile (Git Sync, Linux only).** Covered for the pre-alpha, not on a second machine. [RSP-001 Profile A](roaming-and-engram-sync.md#pre-alpha-implementation-status) is built in two deliveries: the Memory section observes the state per project (R1-R3, R11) and the user-run Publish exports, records the export, commits and pushes the memory repository (R5, R10, R12). The handoff carries the observed memory plane and `current` with its watermark (envelope 1.2); the sender proposes publishing first and a configured receiver is refused a claim while its own memory is `stale` or lacks the sender's watermark (R9, [HTP-001](handoff-transaction-protocol.md)). The evidence is tests on one machine, with real Git repositories and a fake Engram binary, plus one smoke test of the real Engram 3.7.2 on an empty store; no packaged-build evidence, and the memory itself still does not travel with the handoff. Residuals: memory saved outside Omnifrons after a publish is not detected, the last run end is lost at restart, and a concurrent external `engram sync` is not serialized. The user-run Receive (pull and import, R5) is added, and is offered when a claim is refused for a pending import; the user then claims again. Sync now, `alert.raised` (R4), Cloud, and profile switching are outside the slice.
- **Markdown diagnostics and Orb hydration.** Outside this slice.
- **Interruptions.** Prepare, publish, claim, and cleanup end recoverable or explicitly `uncertain` in tests that fail each Git step before or after it runs and lose each journal write. Receive's import ends recoverable or explicitly incomplete in tests that cut it off at the fetch, after the fetch or the pull, at the import's deadline, at the status read after it and at the ledger, and with a Git lock left behind. The switch ends recoverable or explicitly `uncertain` in tests that fail or cut off each step, including a crash after its target started (a durable started mark), and the Switch section lists a pending switch after an app restart so it can be resumed or cancelled. The VP-S17 matrix on packaged builds is still to run.
- **Blocks.** Dirty submodules (every submodule pointer change blocks for now), nested repositories, LFS pointers and filter attributes, unselected binary files and files over 5 MiB, credential paths and secret-shaped content, and an operation in progress (merge, rebase, cherry-pick, revert, bisect) or a conflicted index are detected and block approval in the tests. Secret detection cannot prove absence.
- **ADR-0002 outcome.** Outside this slice. Stage 1 recorded **remediate** on 2026-12-30 ([ADR-0002 Stage 1 outcome](evidence/VP-001/adr-0002-stage-1-outcome.md)): 8 of the 21 Linux scenarios pass, 7 are uncertain, 6 have no row and none fails. The ADR stays Proposed until the remediation items close and Stage 1 is recorded again.

### Explicit non-goals

- Voice, production installers, broad adapter coverage, public adapter SDK, or public headless CLI.
- Concurrent writers or an offline distributed lock.
- Automatic semantic conflict resolution.
- Production update, migration, or sandbox guarantees.

## Alpha

### Question and risk retired

Can the proven contract be installed and exercised reproducibly on the supported Windows, macOS, and Linux matrix while reporting the limits of its control truthfully?

### Scope

- Coherent text conversation and control panel.
- Built-in adapter capability negotiation, approvals, cancellation, and process supervision.
- Device-local executable approval and re-probe before launch.
- Installation diagnostics for Git, Engram, vault, secure storage, and selected harnesses.
- Workspace Git roaming with one active writer and explicit fork detection.
- Engram Git Sync profile by default; Engram Cloud profile as an optional alternative.
- Crash recovery, backups, migration fixtures, and mediated access to knowledge and delivery artifacts.
- Renderer content-security baseline and safe support-bundle behavior.

### Exit criteria

- Clean installations complete the supported text, switch, roaming, and recovery journeys on every declared matrix entry.
- Scope is labelled `sandbox-enforced`, `harness-enforced`, or `advisory`; unsupported containment is never implied.
- Runtime Engram configuration is checked against the selected authority before handoff.
- Unsupported harness versions, changed executable identities, insecure secret custody, and conflict states produce actionable blocks.
- Persisted portable formats are versioned and migration fixtures cover the declared upgrade graph.
- ADR-0002's Windows and macOS baselines pass VP-001, including the Windows containment scenario (VP-S5) and the macOS containment scenario (VP-S7), or record approved, bounded exceptions; a failure re-opens the ADR-0002 decision.

### Explicit non-goals

- Stable public extension API, public headless CLI, multiwriter synchronization, enterprise fleet controls, or hosted inference.
- Support for combinations classified only as detected or preview.

## Beta

### Question and risk retired

Can external pilot users install, understand, update, recover, and use text and voice without developer intervention or hidden security assumptions?

### Scope

- Signed beta installers after the update-trust architecture is accepted.
- Controlled migrations and recovery under the published upgrade graph.
- Guided Git, handoff, Engram, and secret-provisioning recovery.
- Voice input/output with explicit consent, visible capture/transmission state, retention policy, and text fallback.
- Threat-model review, renderer-content review, accessibility validation, and external pilots.
- Engram Cloud profile tested as optional; no dual-authority mode.
- Bounded support matrix and privacy-aware diagnostics.

### Exit criteria

- External users complete install, text/voice work, harness switch, device handoff, and recovery from public pilot documentation.
- Voice failure preserves the complete text workflow and never hides capture or transmission state.
- Update, rollback-before-mutation, Git conflict, forked writer, stale memory, offline, and corrupted-state drills pass.
- No release-blocking security or data-loss finding remains open.
- The legal-readiness gate below permits the intended pilot distribution and service description.

### Explicit non-goals

- Unreviewed community adapters, organization fleet management, compliance certification, multiwriter operation, native mobile, or always-listening voice.

## Version 1.0

### Question and risk retired

Can the project sustain a bounded compatibility, security, migration, recovery, and support contract?

### Scope

- Stable built-in adapter behavior and checkpoint interoperability; no public adapter SDK promise.
- Stable portable configuration, workspace namespace, checkpoint/handoff envelope, sync states, and persisted interaction preferences.
- Supported text and voice behavior defined by the compatibility and voice contracts.
- Published support matrix, migration graph, rollback boundary, update trust, and disaster-recovery procedures.
- Signed releases, accepted license/distribution model, cleared product name, and reconciled architecture baseline.

### Exit criteria

- Every 1.0 public surface has an owner, version domain, migration rule, deprecation rule, and recovery path.
- Upgrade and rollback drills pass for every edge in the declared supported upgrade graph on each supported OS family.
- Built-in adapters pass the internal conformance suite for their declared harness ranges.
- Text and voice meet the published accessibility, privacy, consent, retention, and fallback contract.
- License, naming, governance, threat-model, update-trust, migration/recovery, and support evidence is approved and retained.
- A clean-room installation and paid-deployment rehearsal complete from the distributable artifacts.

### Explicit non-goals

- Agent runtime, model hosting, vendor-session transfer, universal compatibility, public adapter SDK, public headless CLI, or concurrent writers.

## Legal-readiness gate

ADR-0001 is Accepted and the canonical [Apache License 2.0](../LICENSE) text is committed. Public source distribution is permitted under that license. Dependency, bundled-asset, contribution, trademark, binary-distribution, and service-model review remain release gates; the source license does not clear those separate risks.

Any Engram Cloud service must be described accurately as customer-selected setup/support or self-hosted operation unless separate resale, co-branding, or managed-service authority is confirmed.

## Promotion and approval gates

| Promotion | Required evidence | Accountable role | Approver |
| --- | --- | --- | --- |
| Pre-alpha -> Alpha | Portable-work proof, protocol drafts, desktop spike result, open-risk disposition | Project Maintainer | Project Owner |
| Alpha -> Beta | Threat model, renderer security, update trust, migration/recovery plan, legal distribution readiness | Project Maintainer | Project Owner after Security Reviewer and Legal Counsel advice |
| Beta -> 1.0 | Accepted public contracts, naming clearance, support matrix, external-pilot and recovery evidence | Project Maintainer | Project Owner |
| 1.x breaking proposal | Compatibility impact and migration evidence | Decision Owner | Project Owner through a major-version ADR |

Exceptions require a recorded owner, approver, scope, rationale, expiry, evidence, and rollback plan. An exception cannot relabel uncertain or unsupported behavior as guaranteed.

## Post-1.0 evidence horizons

- Publish an adapter SDK only when repeated demand, isolation, signing, compatibility, and maintenance evidence justify it.
- Publish a headless CLI only when a defined automation/recovery use case and security contract justify it.
- Design multiwriter roaming only when single-writer handoff is a demonstrated customer barrier.
- Add organizational policy, audit, identity, or fleet operations only from repeated paid demand.
- Advance Orb projections only when real vault size and navigation evidence justify them.
- Explore mobile or ambient voice only when value exceeds privacy, platform, and support cost.

**Version 2.0 exists only when a necessary change breaks an established 1.x public contract.**

## Promotion evidence

Promotion records include exact conformance results, platform builds, recovery drills, migration fixtures, security findings, pilot evidence, support burden, approved exceptions, approver identity, and decision date. A feature that cannot be supported or recovered does not qualify a stage for promotion.
