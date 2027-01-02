/**
 * With `./handoff.ts` (the portable-work handoff's wrappers) and
 * `./vault.ts` (the Markdown vault's), the renderer's only import of
 * `@tauri-apps/api/core`. Every other renderer
 * module reaches the demo-harness and executable-approval IPC surface
 * through this module's typed wrappers, never `invoke` directly
 * (`docs/spike-log.md` § IPC contract).
 *
 * The types below mirror `src-tauri/src/ipc/dto.rs` field-for-field: the
 * renderer only ever sees these shapes, never a Rust domain type.
 *
 * ## Mocking `Channel` in tests
 *
 * `@tauri-apps/api/mocks`' `mockIPC(cb)` replaces
 * `window.__TAURI_INTERNALS__.invoke`, which is exactly what the real
 * `invoke()` in `@tauri-apps/api/core` calls with its `args` object
 * untouched -- no JSON serialization happens at that layer (serialization
 * to the wire only happens deeper, inside the real bridge `mockIPC`
 * replaces). So the `onFrame` key the mock handler receives in `args` is
 * the exact live `Channel` instance `harnessSpawn` constructed, not a
 * serialized placeholder string. Calling `args.onFrame.onmessage(frame)`
 * from inside the mock handler is therefore the approach that works, and
 * is what `harness.test.ts` does; no `Channel` mock or module-level hook
 * is needed.
 */
import { Channel, invoke } from '@tauri-apps/api/core'

import type { HandoffDetailCode, HandoffDetailShellError, HandoffShellCode } from './handoff'
import type { MemoryShellCode } from './memory'
import type { ProviderShellCode } from './provider'
import type { VaultShellCode } from './vault'

/**
 * The closed set of harness kinds a caller may request, as it crosses IPC.
 *
 * Internally tagged, mirroring `src-tauri/src/ipc/dto.rs`'s
 * `HarnessKindDto` verbatim: each variant bundles exactly the parameters
 * that kind needs, rather than a flat `kind` string plus separate
 * `rateHz`/`lines`/`approvalId` fields most of which would be meaningless
 * for any given kind -- an invalid combination (e.g. `approved` with a
 * `rateHz`) is inexpressible on the wire, not merely rejected after the
 * fact (`docs/spike-log.md` § Slice 2).
 */
/**
 * Launch the built-in adapter named by `adapterId` against the executable
 * behind `approvalId`, delivering `prompt` -- added in the spike slice-3
 * spike (`docs/spike-log.md` § Slice 3). Carries no `rateHz`/`lines`, and no
 * program path or argument vector: `adapterId`'s own fixed `argvTemplate`
 * supplies the only argv this launch will ever use, entirely Rust-side.
 */
export type HarnessKind =
  | { type: 'demo-lines'; rateHz: number; lines: number }
  | { type: 'demo-ignores-sigterm'; rateHz: number; lines: number }
  | { type: 'approved'; approvalId: ApprovalId }
  | { type: 'adapter'; adapterId: string; approvalId: ApprovalId; prompt: string }

/** A process identifier crossing IPC: a bare number on the wire. */
export type ProcessId = number

/** A probed-but-not-yet-approved candidate's opaque handle. */
export type CandidateId = number

/**
 * An approval id, as it crosses IPC: 16 lowercase hex characters (a derived
 * `u64` does not survive a JSON number's 53-bit mantissa, so it is a string
 * on the wire, the same convention {@link ArtifactApprovalId} already uses).
 * Opaque: never parsed by the renderer.
 */
export type ApprovalId = string

/** The closed set of terminal-state tokens a process can report. */
export type ProcessTerminalStateTag = 'exited' | 'killed' | 'orphan-risk/uncertain'

/**
 * A process's terminal state: `state` is always one of the three closed
 * tokens, and `code` is always present -- `null` except when `state` is
 * `exited` and the platform reported an exit code.
 */
export interface ProcessTerminalState {
  state: ProcessTerminalStateTag
  code: number | null
}

/** A process's observed status, as `harness_observe` returns it. */
export type ProcessStatus =
  | { status: 'running' }
  | ({ status: 'terminal' } & ProcessTerminalState)

interface HarnessTextFrameBody {
  id: ProcessId
  seq: number
  droppedBefore: number
  /**
   * `true` when this frame's `text` is only the head of a line whose
   * remainder follows in the next text frame on the same stream -- the
   * supervisor splits a captured line exceeding its per-frame byte cap
   * across consecutive frames and flags every frame but the last. `false`
   * when `text` ends the line. Mirrors `src-tauri/src/ipc/dto.rs`'s text
   * frame body field-for-field (spike slice 3); no renderer surface
   * reassembles split lines yet, so this field is carried but not rendered.
   */
  continued: boolean
  text: string
}

interface HarnessStateFrameBody extends ProcessTerminalState {
  id: ProcessId
  seq: number
  droppedBefore: number
}

/**
 * [`omnifrons_domain::adapter::AgentPhase`]'s tag, as it crosses IPC --
 * paired with a `state` {@link AgentEvent}'s own `subtype` as an
 * always-present (`null` unless `finished`) sibling field.
 */
export type AgentPhaseTag = 'init' | 'finished' | 'exited'

/** One named text observation accompanying a `state` {@link AgentEvent}. */
export interface Observation {
  key: string
  value: string
}

/**
 * The closed set of typed terminal actions a `pty-cli` launch's output may
 * produce (spike slice 4), mirroring `dto.rs`'s `TerminalActionKindDto`:
 * the only two sequence families RCS-001's terminal policy turns into a
 * value (an OSC 0/2 title, an OSC 9 notification), both already sanitized
 * by core -- control and bidirectional-override characters stripped, at
 * most 256 characters. Data to show as text only: never applied to any
 * chrome, `document.title`, or a notification surface.
 */
export type TerminalActionKind = 'title' | 'notification'

/**
 * [`omnifrons_domain::terminal::DropCounts`], as it crosses IPC: per-family
 * counts of terminal control sequences core's normalizer dropped since the
 * previous `terminal-drops` event of the same launch, one field per row of
 * RCS-001's policy table (`fileTransfer` is `file_transfer` in camelCase,
 * like every other wire field).
 */
export interface TerminalDropCounts {
  layout: number
  hyperlink: number
  clipboard: number
  fileTransfer: number
  string: number
  unknown: number
  malformed: number
}

/**
 * One entry an `artifact.publish` proposal names, as it crosses IPC
 * (spike slice 5, HAP-001-R12): the harness's own claim -- a name and the
 * full 64-hex digest it asserts -- never a fact Omnifrons verified. Both
 * are harness-originated text: plain text only, `name` never resolved as
 * a path by the renderer.
 */
export interface ProposedEntry {
  name: string
  sha256: string
}

/**
 * The shell's own run-end inventory summary of a run's subdirectory, as
 * the `candidates` event carries it (spike slice 5): counts by state and
 * attribution, plus the run id `candidatesList` takes -- never a path.
 * `unreadable` counts entries that could not be opened at all (excluded
 * from the candidates), `unmatchedProposals` the proposal entries whose
 * digest no entry carried.
 */
export interface CandidatesSummary {
  runId: string
  total: number
  candidate: number
  outboxEscape: number
  outboxLinked: number
  attributed: number
  unattributed: number
  unreadable: number
  unmatchedProposals: number
}

/**
 * Where a link or image in a {@link RichDocument} points, mirroring
 * `src-tauri/src/ipc/rich_text.rs`'s `RichTargetDto`. `removed` carries no
 * address: the core kept none (RCS-001-R7). `http` is shown as insecure.
 */
export type RichTarget =
  | { kind: 'https'; address: string }
  | { kind: 'http'; address: string }
  | { kind: 'mailto'; address: string }
  | { kind: 'relative'; address: string }
  | { kind: 'removed' }

/** A table column's alignment, mirroring `RichAlignmentDto`. */
export type RichAlignment = 'none' | 'left' | 'center' | 'right'

/** One inline of a {@link RichDocument}, mirroring `RichInlineDto`. */
export type RichInline =
  | { kind: 'text'; text: string }
  /** Inline code, or one raw HTML tag, comment or similar as written; keeps its newlines. */
  | { kind: 'code'; text: string }
  | { kind: 'emphasis'; children: RichInline[] }
  | { kind: 'strong'; children: RichInline[] }
  | { kind: 'soft-break' }
  | { kind: 'hard-break' }
  | { kind: 'link'; children: RichInline[]; target: RichTarget }
  | { kind: 'image'; alt: string; target: RichTarget }

/** One block of a {@link RichDocument}, mirroring `RichBlockDto`. */
export type RichBlock =
  | { kind: 'heading'; level: number; inlines: RichInline[] }
  | { kind: 'paragraph'; inlines: RichInline[] }
  /** `start` is the first item's number, `null` for an unordered list. */
  | { kind: 'list'; start: number | null; items: RichBlock[][] }
  | { kind: 'block-quote'; blocks: RichBlock[] }
  /**
   * `language` is shown as text, never used as a name; `text` keeps its
   * newlines. A raw HTML block arrives as one of these, language `html`,
   * holding its source as written.
   */
  | { kind: 'code-block'; language: string | null; text: string }
  /** A body row may hold more cells than the header. */
  | { kind: 'table'; alignments: RichAlignment[]; header: RichInline[][]; rows: RichInline[][][] }
  | { kind: 'rule' }
  /** Shown as data, never interpreted; keeps its newlines. */
  | { kind: 'front-matter'; text: string }

/**
 * The sanitized tree the core made of a `message`'s Markdown (ADR-0002
 * remediation RM-1), mirroring `src-tauri/src/ipc/rich_text.rs`'s
 * `RichDocumentDto`: a closed set of blocks and inlines, none of which can
 * carry markup. Raw HTML is in it only as the text of code, as written;
 * nothing was removed. Wire data the renderer still checks before painting
 * (`RichText.tsx`), never trusts; a field it does not name, such as the
 * `strippedHtml` count an earlier shell sent, is ignored.
 */
export interface RichDocument {
  blocks: RichBlock[]
}

/**
 * [`omnifrons_domain::adapter::AdapterEvent`], as it crosses IPC.
 * Adjacently tagged (`kind` + `payload`), mirroring
 * `src-tauri/src/ipc/dto.rs`'s `AdapterEventDto` verbatim -- added in the
 * spike slice-3 spike (`docs/spike-log.md` § Slice 3).
 *
 * `unknown`'s `raw` is a plain, already-control-strippable string, never
 * base64 or a byte array -- see `AdapterEventDto::Unknown`'s own doc
 * comment for why lossy decoding is the expected shape here, not a
 * defensive escape hatch this type needs to represent separately.
 *
 * The three `terminal-*` kinds (spike slice 4, `docs/spike-log.md` § Slice
 * 4) are proposed AEC-001 kinds a `pty-cli` launch emits: `terminal-text`
 * is normalized plain text whose `text` keeps a `\n` per framed line end
 * and may end without one (a continued chunk), so a consumer splits lines
 * itself; `terminal-action` is a sanitized title or notification, data to
 * show as text only; `terminal-drops` is the per-family count of dropped
 * control sequences since the previous `terminal-drops` of the same launch.
 *
 * Two kinds (spike slice 5, `docs/spike-log.md` § Slice 5) are the outbox's:
 * `artifact-publish` is the typed publish proposal a line agent recognized
 * -- the harness's claim, entries named by full digest, a proposal the
 * renderer only ever shows and never executes -- and `candidates` is the
 * shell's own run-end inventory summary, emitted once per adapter launch
 * before the terminal `state` frame.
 *
 * One kind (spike slice 5d, `docs/spike-log.md` § Slice 5d) is the
 * wrong-root scan's: `misplaced` is the shell's own run-end scan of the
 * active workspace root, emitted once per adapter launch **after
 * `candidates` and before the terminal `state` frame**, with the launch's
 * `seq` contiguous across all three. Counts only -- no name and no path
 * rides it. A scan that could not run emits the fixed `diagnostic` text
 * `the project could not be scanned for output written outside the outbox`
 * in its place, never a `misplaced` frame claiming nothing was found.
 *
 * One kind (task 5d) names the run's retained harness log: `harness-log`
 * is the shell's own announcement, emitted once per adapter launch right
 * after the log opens and before any other frame of the run. It carries the
 * run id and the fixed relative name `harness-logs/<run id>.jsonl` to show,
 * never a path: the log lives in the app's local data directory and the
 * renderer never learns where.
 *
 * `message` carries the agent's text verbatim and, since RM-1, an optional
 * `rich`: the {@link RichDocument} the core sanitized from it, absent when
 * the core refused the text as over a limit. Without `rich` the text is
 * shown as plain text, exactly as before; every other kind is plain text.
 */
export type AgentEvent =
  | {
      kind: 'state'
      payload: { phase: AgentPhaseTag; subtype: string | null; observations: Observation[] }
    }
  | { kind: 'message'; payload: { text: string; rich?: RichDocument } }
  | { kind: 'tool-call'; payload: { name: string; argumentsText: string } }
  | { kind: 'diagnostic'; payload: { text: string } }
  | { kind: 'unknown'; payload: { raw: string; truncated: boolean } }
  | { kind: 'terminal-text'; payload: { text: string } }
  | { kind: 'terminal-action'; payload: { action: TerminalActionKind; text: string } }
  | { kind: 'terminal-drops'; payload: TerminalDropCounts }
  | { kind: 'artifact-publish'; payload: { entries: ProposedEntry[] } }
  | { kind: 'candidates'; payload: CandidatesSummary }
  | { kind: 'misplaced'; payload: ScanSummary }
  | { kind: 'harness-log'; payload: { runId: string; name: string } }

interface HarnessEventFrameBody {
  id: ProcessId
  seq: number
  droppedBefore: number
}

/** One streamed frame delivered over `harness_spawn`'s `onFrame` channel. */
export type HarnessFrame =
  | { stream: 'stdout'; body: HarnessTextFrameBody }
  | { stream: 'stderr'; body: HarnessTextFrameBody }
  | { stream: 'state'; body: HarnessStateFrameBody }
  | { stream: 'event'; body: HarnessEventFrameBody & AgentEvent }

/** The closed set of error codes a failed IPC command reports. */
export type ShellErrorCode =
  | 'unknown-process'
  | 'spawn-failed'
  | 'already-subscribed'
  | 'invalid-request'
  | 'too-many-processes'
  | 'no-candidate'
  | 'not-executable'
  | 'probe-failed'
  | 'too-large'
  | 'unapproved'
  | 'changed-since-approval'
  | 'shadowed-path'
  | 'revoked'
  | 'approval-store-unavailable'
  /** `harness_spawn`'s `kind: "adapter"` named an `adapterId` outside the closed, built-in adapter set. */
  | 'unknown-adapter'
  /** An adapter launch's prompt exceeds the 16 KiB size cap. */
  | 'prompt-too-large'
  /** No active workspace was picked, or an adapter's `cwd` resolves outside it. */
  | 'workspace-unavailable'
  /** An adapter's declared (or otherwise requested) environment variable name looks secret-shaped. */
  | 'secret-shaped-env'
  /** `workspace_pick`'s folder dialog was canceled (no folder was selected). */
  | 'no-workspace'
  /**
   * `harness_spawn`'s `kind: "adapter"` named the `pty-cli` adapter on a
   * platform where spike slice 4 implements no pseudo-terminal launch
   * (Windows). Nothing was spawned.
   */
  | 'pty-unsupported'
  /**
   * A `pty-cli` launch's prompt contains a C0 control character other than
   * newline and tab (or DEL) -- something a terminal's line discipline would
   * interpret rather than type; refused at plan-building time, nothing was
   * spawned (spike slice 4).
   */
  | 'prompt-not-typeable'
  /**
   * The project's outbox declaration is invalid -- the classification
   * policy could not be loaded, or the declared path resolves outside the
   * project or is a link -- so ingestion is blocked (`candidates_list`;
   * HAP-001-R8, spike slice 5).
   */
  | 'outbox-invalid'
  /**
   * An adapter launch could not prepare its run subdirectory: the outbox
   * failed its pre-creation check, something already sits at the
   * subdirectory's path, or handle verification failed; nothing was spawned
   * (HAP-001-R10, D14; spike slice 5).
   */
  | 'outbox-unavailable'
  /**
   * The published copy's digest did not verify against the approved
   * digest, or the held handle's bytes changed since they were digested;
   * the copy is discarded and the entry preserved (`artifact_publish`;
   * HAP-001-R21, spike slice 5b).
   */
  | 'integrity-mismatch'
  /**
   * The publication identity is already registered for this project; the
   * existing record is acknowledged by the two ids in
   * {@link DuplicatePublicationDetail} and nothing new was published
   * (`artifact_publish`; HAP-001-R23, spike slice 5b).
   */
  | 'duplicate-publication'
  /**
   * The product work area resolves inside a registered workspace root, or
   * its journal cannot be used; the operation is refused (HAP-001-R7,
   * spike slice 5b).
   */
  | 'work-area-invalid'
  /**
   * The project declares no asset root, or its device asset path resolves
   * inside a registered workspace root or cannot be written; nothing is
   * copied (HAP-001-R6, R14; spike slice 5b).
   */
  | 'destination-invalid'
  /**
   * At publish time the entry's path no longer names the held handle's
   * file, or the handle is not a regular file; nothing is published and
   * the held bytes are kept as a recovery entry (`artifact_publish`;
   * HAP-001-R18, spike slice 5b).
   */
  | 'outbox-escape'
  /**
   * The held handle's link count is greater than one at publish time
   * (`artifact_publish`; HAP-001-R20, spike slice 5b).
   */
  | 'outbox-linked'
  /**
   * The candidate cannot be approved in its state or class, its digest
   * does not match the approval request, or the re-opened entry's identity
   * facts changed since approval (`artifact_approve`/`artifact_publish`;
   * HAP-001-R22, spike slice 5b).
   */
  | 'refused'
  /** The project's Catalog could not be read or written (spike slice 5b). */
  | 'catalog-unavailable'
  /**
   * `artifact_approve` or `artifact_publish` was called while a supervised
   * process is still running: the shell's mirror of the renderer's frozen
   * publication surface, so a request that bypasses the renderer's guard
   * meets the same answer (spike slice 5b, renderer risk review R1-001).
   * Open again once every run has reached its terminal state; a wait, not
   * a verdict on anything.
   */
  | 'run-active'
  /**
   * A guidance command named a file outside RCS-001's file-name rule (a
   * path, a reserved device name, not Markdown), or the managed file is
   * not a regular file, exceeds the size bound, is not valid UTF-8, could
   * not be read or written, or did not read back as written (spike slice
   * 5c, HAP-001 D18). The rule's own fixed message, never the name.
   */
  | 'guidance-file-invalid'
  /**
   * The managed file's digest (or its absence) differs from the
   * `fileSha256` the request bound to: the surface is stale, nothing was
   * written (spike slice 5c).
   */
  | 'guidance-file-changed'
  /**
   * The managed block was edited inside its sentinels; Omnifrons neither
   * replaces nor removes it -- the user resolves by hand or restores a
   * snapshot (spike slice 5c).
   */
  | 'guidance-block-modified'
  /** The managed block's sentinels are not one intact pair (spike slice 5c). */
  | 'guidance-block-malformed'
  /**
   * `guidance_remove` found no managed block, or `guidance_restore` or
   * `guidance_pin` named a snapshot this project does not hold (spike
   * slice 5c).
   */
  | 'guidance-unmanaged'
  /**
   * `guidance_preview` or `guidance_apply` named the guidance file or the
   * ignore file while the project's outbox is declared as the project root
   * (`.`): it holds every path, so the only rule that keeps all of it out
   * of Git would ignore every file the project ever adds, and the note
   * would tell an agent to treat the whole project as write-only. There is
   * no block to show or write. `guidance_status` still answers for both
   * files.
   */
  | 'guidance-outbox-is-project-root'
  /**
   * The snapshot store under the work area could not be read, is corrupt
   * (a corrupt manifest fails the whole listing), or could not be written
   * (spike slice 5c).
   */
  | 'snapshot-unavailable'
  /**
   * `misplaced_remedy` named a finding this shell's last scan did not
   * report, or reported at a different digest, or nothing sits at that name
   * any more: the surface is stale and nothing was moved, copied or
   * recorded (spike slice 5d, HAP-001-R32). Scan again and retry.
   */
  | 'misplaced-unknown'
  /**
   * The quarantine directory resolves inside a registered workspace root,
   * could not be created owner-only, or could not be written; the file
   * stays exactly where it was found (spike slice 5d, RCS-001-R10).
   */
  | 'quarantine-unavailable'
  /**
   * The wrong-root scan could not walk the active workspace root, so no
   * verdict is claimed for it (spike slice 5d) -- never a claim that
   * nothing was misplaced; carries no detail. Also, since ADR-0005
   * sub-slice 1h, `definition_status`/`definition_verify`'s own
   * definition-tree read failure, which carries
   * {@link DefinitionReasonDetail} exactly like `definition-invalid` does
   * -- the two sources share this one code, so a narrowed `detail` here
   * is always optional.
   */
  | 'scan-failed'
  /**
   * The project's Catalog is corrupt: it has lines this version cannot
   * read, and {@link catalogRepairPreview} says which. Distinct from
   * `catalog-unavailable`, which is a catalog that could not be read or
   * written at all and has no repair to offer (spike slice 5e).
   *
   * This is a **wire change to a slice-5b code**: `CatalogStoreError::Corrupt`
   * rendered `catalog-unavailable` until this slice, so `publications_list`
   * and `artifact_publish` answer a corrupt catalog with this code now.
   */
  | 'catalog-corrupt'
  /**
   * {@link catalogRepair}'s `sha256` is not the catalog's own digest any
   * more: the preview is stale and nothing was rewritten (spike slice 5e).
   */
  | 'catalog-changed'
  /**
   * The catalog carries a line this repair may not drop -- a `record` whose
   * `catalogId` disagrees with its identity, which is the only line
   * registering that artifact (HAP-001-R39), or a line this version cannot
   * decode (HAP-001-R40) -- or there is nothing to drop at all, or the
   * rules would not yield a readable catalog. Nothing was rewritten (spike
   * slice 5e).
   */
  | 'repair-refused'
  /**
   * {@link recoveryApprove} named a digest no recovery entry of this
   * device's journal carries, or whose entry could not be opened at all
   * (HAP-001-R18; spike slice 5e).
   */
  | 'recovery-unknown'
  /**
   * The agent definition scan or verify met a shape the filesystem port
   * must never produce: an invalid nesting relation, a directory whose
   * identity files repeat a kind, or a snapshot repeating a path. Never
   * reached from an ordinary workspace; carries the reason token in
   * {@link DefinitionReasonDetail} (ADR-0005 sub-slice 1h).
   */
  | 'definition-invalid'
  /**
   * The plan an apply names no longer matches the definition on disk: the
   * files changed since the preview, or the id was never a plan for this
   * root. Nothing further is written; preview again (ADR-0005 decision 3).
   * Carries the reason token in {@link DefinitionReasonDetail}.
   */
  | 'plan-stale'
  /**
   * `harness_spawn`'s launch panicked before it answered. The message names
   * the last launch step reached; nothing is known to have been spawned.
   * `harness_stop`, `harness_observe`, `harness_kept_run` and
   * `harness_attach` answer it too when their shell task panics; their
   * message names the call instead.
   */
  | 'launch-panicked'
  /**
   * `harness_spawn`'s launch did not finish within the shell's budget. The
   * message names the last launch step reached.
   */
  | 'launch-timed-out'
  /**
   * {@link harnessSendInput} named a run that is not live in a
   * pseudo-terminal: it has reached its terminal state, it was launched
   * without a terminal, or its terminal is already closed. Nothing was
   * written (#187).
   */
  | 'input-unavailable'
  /**
   * {@link harnessSendInput}'s line is empty, holds a line break, or holds a
   * character a terminal's line discipline would interpret rather than
   * type -- the rule `prompt-not-typeable` applies to a typed prompt.
   * Nothing was written (#187).
   */
  | 'input-not-typeable'
  /**
   * {@link harnessSendInput}'s line is over 1,023 UTF-8 bytes, the most that
   * fits with its Enter in the smallest supported canonical input queue
   * (macOS, 1,024 bytes). Nothing was written (#187).
   */
  | 'input-too-large'
  /**
   * {@link harnessSendInput}'s write to the child's terminal failed or did
   * not finish within the shell's bounded wait (#187).
   */
  | 'input-write-failed'
  /**
   * {@link harnessAttach} named a run id that is not the kept run's: no
   * adapter run was kept under it, or a newer launch replaced it. Nothing
   * was attached (RM-4).
   */
  | 'run-not-kept'
  /**
   * A launch was refused because the application is deciding or carrying
   * out a close: its launch gate is shut until the user goes back. Nothing
   * was started (RM-4).
   */
  | 'app-closing'
  /** {@link switchPrepare} found no live run and no finished run of this app instance to switch from. */
  | 'no-run-to-switch'
  /** A switch named a checkpoint id the store does not hold: never issued, or pruned. */
  | 'checkpoint-unknown'
  /** The switch checkpoint store could not be read or written. */
  | 'checkpoint-store-unavailable'
  /** The stored checkpoint no longer digests to its sealed value: no run may start from it. */
  | 'checkpoint-unverified'
  /** The stored text is not a sealed checkpoint this version reads. */
  | 'checkpoint-malformed'
  /** The active workspace is not the project the checkpoint was taken in. */
  | 'project-mismatch'
  /** The switch could not inventory the active workspace root at all. */
  | 'inventory-unavailable'
  /**
   * {@link switchRestart} or {@link switchCancel} named a switch that
   * already came to an outcome, which is terminal: nothing was spawned and
   * the outcome is unchanged. Carries {@link CheckpointConcludedDetail}.
   */
  | 'checkpoint-concluded'
  /**
   * The portable-work handoff's own codes, from `git-unavailable` to
   * `filter-driver-unsupported`, and `memory-import-pending` (the claim's
   * receiver gate while this device's memory is stale): declared once in
   * `./handoff.ts`, whose wrappers answer them, with their details there too.
   */
  | HandoffShellCode
  /**
   * The Markdown vault's own codes (`vault_pick`'s refusals and the gate's
   * `vault-blocked`): declared once in `./vault.ts`.
   */
  | VaultShellCode
  /**
   * The heavy-asset provider's own codes (issue #269: the Proton Drive
   * provider's setup, upload retry and hydration, and `over-limit`),
   * including the two not provider-prefixed, `observation-unavailable`
   * (a hydrate that could not remember its verified copy) and
   * `transfer-in-flight` (a second transfer of one publication): declared
   * once in `./provider.ts`, whose wrappers answer them.
   */
  | ProviderShellCode
  /**
   * The Engram Git Sync profile's own codes (`memory_configure`'s refusals,
   * `memory-config-unavailable`, `memory_approve`'s `memory-not-engram`, and
   * `memory_publish`'s `memory-conflicted`, `authority-conflict` and Git
   * codes): declared once in `./memory.ts`.
   */
  | MemoryShellCode

/** `changed-since-approval`'s detail: both digests as short hex prefixes. */
export interface ChangedSinceApprovalDetail {
  recordedSha256Short: string
  observedSha256Short: string
}

/**
 * `duplicate-publication`'s detail (spike slice 5b): the existing record's
 * logical identities -- HAP-001-R23's "acknowledge the existing record" --
 * a 64-hex publication identity and the `<asset root id>/<publication
 * hex>` Catalog identity. Display-only text, never a path.
 */
export interface DuplicatePublicationDetail {
  publicationId: string
  catalogId: string
}

/**
 * `definition-invalid`'s detail, and `scan-failed`'s when it comes from a
 * definition-tree read failure rather than the wrong-root scanner: the
 * wrapped `DefinitionError`'s own fixed reason token (ADR-0005 sub-slice
 * 1h; never a path -- see its own `reason` method).
 */
export interface DefinitionReasonDetail {
  reason: string
}

/** `checkpoint-concluded`'s detail: the outcome the switch already came to, which stays. */
export interface CheckpointConcludedDetail {
  outcome: SwitchOutcome
}

/**
 * Structured detail for a {@link ShellError}, carrying values a fixed
 * catalogue `message` must not. Mirrors `dto.rs`'s untagged
 * `ShellErrorDetail`: one field set per carrying code, and the wire shape
 * of the slice-2 `changed-since-approval` detail is unchanged.
 */
export type ShellErrorDetail =
  | ChangedSinceApprovalDetail
  | DuplicatePublicationDetail
  | DefinitionReasonDetail
  | CheckpointConcludedDetail

/**
 * A failed IPC command's error payload. `detail` is present only for the
 * codes that carry structured, non-path data alongside the message, each
 * with its own shape -- discriminated on `code` here, so a banner that
 * narrows on the code sees the matching detail type and no other; every
 * other code carries none.
 *
 * `scan-failed` is split from the other three carrying codes: a
 * definition-tree read failure attaches `DefinitionReasonDetail` exactly
 * like `definition-invalid` does, but the wrong-root scanner's own
 * `scan-failed` (`ScanError::Unreadable`) never attaches any detail at
 * all. The two call sites genuinely disagree, so `scan-failed`'s detail
 * stays optional for a stronger reason than the wire's own blanket
 * `Option` every carrying code already has.
 *
 * The handoff codes that carry a detail take their arms from
 * `./handoff.ts` ({@link HandoffDetailShellError}); the rest are in the
 * first arm with every other code that carries none.
 */
export type ShellError =
  | {
      code: Exclude<
        ShellErrorCode,
        | 'changed-since-approval'
        | 'duplicate-publication'
        | 'definition-invalid'
        | 'plan-stale'
        | 'scan-failed'
        | 'checkpoint-concluded'
        | HandoffDetailCode
      >
      message: string
      detail?: undefined
    }
  | { code: 'changed-since-approval'; message: string; detail?: ChangedSinceApprovalDetail }
  | { code: 'duplicate-publication'; message: string; detail?: DuplicatePublicationDetail }
  | { code: 'definition-invalid'; message: string; detail?: DefinitionReasonDetail }
  | { code: 'plan-stale'; message: string; detail?: DefinitionReasonDetail }
  | { code: 'scan-failed'; message: string; detail?: DefinitionReasonDetail }
  | { code: 'checkpoint-concluded'; message: string; detail?: CheckpointConcludedDetail }
  | HandoffDetailShellError

/** Type guard for a rejected `invoke`'s error value being a {@link ShellError}. */
export function isShellError(error: unknown): error is ShellError {
  return (
    typeof error === 'object' &&
    error !== null &&
    'code' in error &&
    'message' in error &&
    typeof (error as { code: unknown }).code === 'string' &&
    typeof (error as { message: unknown }).message === 'string'
  )
}

/** [`omnifrons_domain::executable::PlatformEvidence`], as it crosses IPC. */
export type PlatformEvidence =
  | { os: 'unix'; mode: number }
  | { os: 'windows'; extension: string; attributes: number }

/**
 * An executable identity's evidence, as it crosses IPC. `canonicalPath` is
 * the *one* place a filesystem path reaches the renderer at all in this
 * surface (TM-001-R7 display) -- the raw path a user picked in the OS
 * file dialog is never returned.
 */
export interface Evidence {
  canonicalPath: string
  size: number
  sha256: string
  sha256Short: string
  modifiedAt: number | null
  platform: PlatformEvidence
}

/** `executable_pick_and_probe`'s success payload. */
export interface ProbeResult {
  candidateId: CandidateId
  evidence: Evidence
}

/** An approval's status tag, as it crosses IPC. */
export type ApprovalStatus = 'active' | 'revoked'

/**
 * Whether an active approval's executable is still where, and the size, it
 * was approved (#184), judged by the shell when it lists the approvals, from
 * metadata alone. A hint for the lists: the launch gate's re-probe stays the
 * authority, so `present` means nothing was seen against the file, not that
 * its content was verified.
 */
export type ExecutablePresence = 'present' | 'missing' | 'changed'

/** One approval on record, as it crosses IPC. */
export interface Approval {
  approvalId: ApprovalId
  evidence: Evidence
  approvedAt: number
  status: ApprovalStatus
  /** Ms since epoch once `status` is `revoked`; `null` while `active`. */
  revokedAt: number | null
  /** The executable's presence while `active`; `null` once `revoked`. */
  presence: ExecutablePresence | null
}

// -- Slice 3: workspace, adapters, and the "event" harness frame --

/**
 * A workspace directory, as it crosses IPC. `displayPath` is the
 * workspace's canonical filesystem path -- the same, deliberate exception
 * `Evidence.canonicalPath` already makes for TM-001-R7 display; a workspace
 * path is not secret, and an adapter's process runs with it as its own
 * working directory regardless.
 */
export interface Workspace {
  displayPath: string
  /**
   * Whether the product work area still resolves outside this workspace,
   * re-checked on every workspace registration (HAP-001-R7; spike slice 5b)
   * so the next publication command is not the first to notice a workspace
   * registered over it. Mirrors `dto.rs`'s `WorkspaceDto.work_area`.
   */
  workArea: WorkAreaState
}

/**
 * The product work area's state against the active workspace, as it
 * crosses IPC (`docs/spike-log.md` § Slice 5b): `valid`, or
 * `work-area-invalid` when the area resolves inside the workspace root --
 * every publication command refuses with the same-named `ShellErrorCode`
 * until it is fixed. Mirrors `dto.rs`'s `WorkAreaStateTag`.
 */
export type WorkAreaState = 'valid' | 'work-area-invalid'

/** [`omnifrons_domain::adapter::TransportClass`], as it crosses IPC. */
export type TransportClass = 'structured-streaming-cli' | 'pty'

/**
 * [`omnifrons_domain::adapter::PromptChannel`], as it crosses IPC.
 * `pty-typed` (spike slice 4) is the `pty-cli` adapter's channel: the
 * prompt is typed into the child's controlling terminal followed by a
 * carriage return; nothing is closed.
 */
export type PromptChannel = 'stdin-then-close' | 'argv' | 'pty-typed'

/**
 * [`omnifrons_domain::scope::ScopeMode`], as it crosses IPC -- every
 * built-in adapter in this slice reports `advisory` (`docs/spike-log.md`
 * § Slice 3).
 */
export type ScopeMode = 'sandbox-enforced' | 'harness-enforced' | 'advisory'

/**
 * One built-in adapter's descriptor, as it crosses IPC -- metadata only:
 * deliberately never `argvTemplate` or `declaredEnv`'s resolved values,
 * which are the shell's own launch-time concern, never the renderer's.
 */
export interface AdapterDescriptor {
  id: string
  displayName: string
  transportClass: TransportClass
  promptChannel: PromptChannel
  scopeMode: ScopeMode
  notes: string
}

/**
 * Spawn a harness or an approved executable, and stream its captured
 * output to `onFrame`.
 *
 * Creates a fresh `Channel<HarnessFrame>`, wires its `onmessage` to
 * `onFrame`, and invokes `harness_spawn` with exactly `{ kind, onFrame }`
 * -- `kind` alone carries every parameter that variant needs (`rateHz`/
 * `lines` for a demo kind, `approvalId` for `approved`), so no top-level
 * program path or argument vector ever crosses this call, matching the
 * IPC contract in `docs/spike-log.md`.
 */
export async function harnessSpawn(
  kind: HarnessKind,
  onFrame: (frame: HarnessFrame) => void,
): Promise<ProcessId> {
  const channel = new Channel<HarnessFrame>()
  channel.onmessage = onFrame

  return invoke('harness_spawn', { kind, onFrame: channel })
}

/** Stop a spawned demo harness, gracefully then forcefully, within `deadlineMs`. */
export async function harnessStop(
  id: ProcessId,
  deadlineMs: number,
): Promise<ProcessTerminalState> {
  return invoke('harness_stop', { id, deadlineMs })
}

/**
 * One key {@link harnessSendInput} can send to a live pseudo-terminal child
 * (#187): a closed set the shell maps to fixed bytes -- Enter to a carriage
 * return, Escape to `ESC`, each arrow to its normal cursor-mode sequence.
 * The renderer names a key and never sends raw bytes.
 */
export type TerminalKey = 'enter' | 'escape' | 'up' | 'down' | 'left' | 'right'

/**
 * What {@link harnessSendInput} delivers to a live pseudo-terminal child
 * (#187), internally tagged on `kind`: a `line` is typed and followed by a
 * carriage return the shell appends, a `key` is one {@link TerminalKey}.
 */
export type TerminalInput = { kind: 'line'; text: string } | { kind: 'key'; key: TerminalKey }

/**
 * Send one line or one key to the live pseudo-terminal child `id` names,
 * so the operator can answer a dialog the child shows (#187).
 *
 * Invokes `harness_send_input` with exactly `{ id, input }`. Resolves once
 * the shell has written the bytes; rejects with a {@link ShellError}
 * otherwise -- `unknown-process` for an id it does not know,
 * `input-unavailable` for a run that is not live in a terminal,
 * `input-not-typeable` or `input-too-large` for a line it refuses, and
 * `input-write-failed` for a write that failed or did not finish in time.
 * Nothing is written in any refused case.
 */
export async function harnessSendInput(id: ProcessId, input: TerminalInput): Promise<void> {
  await invoke('harness_send_input', { id, input })
}

/**
 * The latest adapter run the shell keeps in memory (RM-4), as
 * `harness_kept_run` returns it: `kept` frames remain, `evictedFrames`
 * older ones are gone, and those had announced `evictedDrops` frames the
 * supervisor dropped before them.
 */
export interface KeptRun {
  id: ProcessId
  runId: string
  adapterId: string
  prompt: string
  ended: boolean
  kept: number
  evictedFrames: number
  evictedDrops: number
}

/** What {@link harnessAttach} replayed, with the evictions as in {@link KeptRun}. */
export interface AttachedRun {
  replayed: number
  evictedFrames: number
  evictedDrops: number
}

/** The kept adapter run, or `null` before the first accepted adapter launch. */
export async function harnessKeptRun(): Promise<KeptRun | null> {
  return invoke('harness_kept_run')
}

/**
 * Attach `onFrame` to the kept run `runId`: every kept frame, in order, then
 * the live ones. A window attached before is sent nothing more. Rejects with
 * `run-not-kept` when `runId` is not the kept run's.
 *
 * The kept frames come in the command's answer, and a live frame can arrive
 * before it: those wait here until the kept ones were delivered.
 */
export async function harnessAttach(
  runId: string,
  onFrame: (frame: HarnessFrame) => void,
): Promise<AttachedRun> {
  // Direct delivery starts only once the queue is empty, so a live frame
  // sent while the queue drains (even from inside `onFrame`) joins its end.
  const queue: HarnessFrame[] = []
  let direct = false
  const channel = new Channel<HarnessFrame>()
  channel.onmessage = (frame) => {
    if (direct) onFrame(frame)
    else queue.push(frame)
  }

  const { frames, evictedFrames, evictedDrops } = await invoke<
    Omit<AttachedRun, 'replayed'> & { frames: HarnessFrame[] }
  >('harness_attach', { runId, onFrame: channel })
  queue.unshift(...frames)
  for (let frame = queue.shift(); frame !== undefined; frame = queue.shift()) onFrame(frame)
  direct = true
  return { replayed: frames.length, evictedFrames, evictedDrops }
}

/** Observe a spawned demo harness's current status. */
export async function harnessObserve(id: ProcessId): Promise<ProcessStatus> {
  return invoke('harness_observe', { id })
}

/**
 * Open the native OS file picker and probe whatever the user selected.
 * The raw path the user picked is never returned -- only
 * `evidence.canonicalPath`, the resolved path (TM-001-R7 display).
 */
export async function executablePickAndProbe(): Promise<ProbeResult> {
  return invoke('executable_pick_and_probe')
}

/**
 * Everyone listening for a change to the approvals on record (#182). The
 * approval surface and the panels that offer an approval are siblings with
 * no shared state, so a panel that fetched `approvals_list` at mount kept
 * offering that list until a restart. The wrappers below are the one path
 * every approve and revoke takes, so they announce a change here, and a
 * panel re-reads the list itself -- the shell stays the only source of the
 * records.
 */
const approvalsListeners = new Set<() => void>()

/**
 * Calls `listener` after every approve or revoke that the shell recorded
 * through this module (a rejected call announces nothing). Returns the
 * unsubscribe function. A listener re-reads `approvals_list` and routes its
 * own failure to its own panel; it must not throw, because it runs inside
 * the approve or revoke call that announced the change.
 */
export function onApprovalsChanged(listener: () => void): () => void {
  approvalsListeners.add(listener)
  return () => {
    approvalsListeners.delete(listener)
  }
}

function announceApprovalsChanged(): void {
  for (const listener of [...approvalsListeners]) listener()
}

/** Approve a previously probed candidate. */
export async function executableApprove(candidateId: CandidateId): Promise<Approval> {
  const approval = await invoke<Approval>('executable_approve', { candidateId })
  announceApprovalsChanged()
  return approval
}

/** Revoke a previously recorded approval. */
export async function executableRevoke(approvalId: ApprovalId): Promise<void> {
  await invoke('executable_revoke', { approvalId })
  announceApprovalsChanged()
}

/** List every approval on record. */
export async function approvalsList(): Promise<Approval[]> {
  return invoke('approvals_list')
}

/**
 * Open the native OS folder picker and, on a selection, make it this
 * shell's single active workspace, replacing any previously active one.
 *
 * # Errors
 * Rejects with `no-workspace` if the dialog was canceled, or the selected
 * path could not be resolved into a valid, existing directory; with
 * `run-active`, changing nothing, while a model switch step is in
 * progress ({@link switchPrepare}, {@link switchRestart}).
 */
export async function workspacePick(): Promise<Workspace> {
  return invoke('workspace_pick')
}

/** The currently active workspace, or `null` if none has been picked yet. */
export async function workspaceCurrent(): Promise<Workspace | null> {
  return invoke('workspace_current')
}

/**
 * List every built-in adapter's descriptor -- metadata only, never argv or
 * resolved environment values (`docs/spike-log.md` § Slice 3).
 */
export async function adaptersList(): Promise<AdapterDescriptor[]> {
  return invoke('adapters_list')
}

// -- Slice 5: the outbox status and the candidates inventory --

/**
 * The outbox's state for the active workspace, mirroring `dto.rs`'s
 * `OutboxStateTag`: `valid` (the declaration is valid; the outbox exists,
 * or does not exist yet and the first adapter launch creates it),
 * `outbox-invalid` (the declared path resolves outside the project or is a
 * link, or the policy declaring it could not be loaded; HAP-001-R8), or
 * `outbox-unavailable` (something that is not a directory sits at the
 * declared path, or it could not be read; HAP-001-R10).
 */
export type OutboxState = 'valid' | 'outbox-invalid' | 'outbox-unavailable'

/**
 * Why `outboxStatus` reports a non-`valid` state: a fixed token, never the
 * underlying error's text, mirroring `dto.rs`'s `OutboxReasonTag`.
 */
export type OutboxReason =
  | 'outside-project'
  | 'link'
  | 'not-a-directory'
  | 'unreadable'
  | 'policy-unreadable'
  | 'policy-corrupt'
  | 'policy-invalid'

/**
 * `outbox_status`'s payload. `outbox` is the outbox's canonical
 * filesystem path, present only when the declaration is valid and the
 * directory exists: identity evidence flowing core -> renderer for display
 * (where a run's output lands) -- the third explicit exception to
 * RCS-001-R14's no-raw-path rule alongside `Evidence.canonicalPath` and
 * `Workspace.displayPath` (`docs/spike-log.md` § Slice 5). Display-only:
 * never sent back in any command, and never shown for a directory that
 * failed validation. `declared` and `policyPath` are project-relative
 * names, not device paths; `declared` is `null` when the policy itself
 * could not be loaded.
 */
export interface OutboxStatus {
  declared: string | null
  outbox: string | null
  exists: boolean
  state: OutboxState
  reason: OutboxReason | null
  policyPath: string
  /**
   * The policy's asset root identity token (spike slice 5b): the destination
   * HAP-001-R22 shows on the approval surface before the decision -- one
   * token, never a path; `null` when the policy declares none or could not
   * be loaded, in which case every approval would fail `destination-invalid`.
   * Mirrors `OutboxStatusDto.asset_root_id`.
   */
  assetRootId: string | null
}

/**
 * [`omnifrons_domain::outbox::CandidateState`], as it crosses IPC: a
 * validated `candidate`, or a refused entry -- `outbox-escape` (a link or a
 * non-regular file, never dereferenced) or `outbox-linked` (a link count
 * above one) -- carrying no digest facts (HAP-001-R20).
 */
export type CandidateState = 'candidate' | 'outbox-escape' | 'outbox-linked'

/** [`omnifrons_domain::outbox::ArtifactClass`], as it crosses IPC. */
export type ArtifactClass =
  | 'generated-heavy'
  | 'git-tracked'
  | 'portable-text'
  | 'executable'
  | 'unclassified'

/**
 * [`omnifrons_domain::outbox::Attribution`], as it crosses IPC: attributed
 * to the run whose own publish proposal named the entry by digest, or
 * unattributed -- location alone never attributes (HAP-001-R11).
 */
export type Attribution = { kind: 'run'; runId: string } | { kind: 'unattributed' }

/**
 * One candidate entry, as `candidates_list` returns it: its name relative
 * to the outbox (a producer-supplied name -- plain text only, never
 * resolved as a path by the renderer), the facts taken from its handle --
 * every one `null` for a refused entry, where nothing was digested -- its
 * attribution, and its state. `detectedType` is a `DetectedType` token
 * (`pdf`, `png`, `markdown`, `plain-text`, `unknown`, ...), shown as text.
 * Never a device path.
 */
export interface Candidate {
  name: string
  size: number | null
  /**
   * The full 64-hex content digest (spike slice 5b): the identity fact
   * `artifactApprove` names the candidate by, so an approval is made from
   * the row itself -- identity evidence, not a secret, under the same
   * TM-001-R7 display precedent as `Evidence.sha256` -- and `null` for a
   * refused entry, where nothing was digested. Mirrors
   * `CandidateDto.sha256`.
   */
  sha256: string | null
  sha256Short: string | null
  detectedType: string | null
  class: ArtifactClass | null
  attribution: Attribution
  state: CandidateState
}

/**
 * The outbox's status for the active workspace (`docs/spike-log.md` §
 * Slice 5). Read-only: a status query never creates the outbox.
 *
 * # Errors
 * Rejects with `workspace-unavailable` if no workspace is active.
 */
export async function outboxStatus(): Promise<OutboxStatus> {
  return invoke('outbox_status')
}

/**
 * The candidate entries of one run (`runId` given: the inventory taken at
 * that run's end, attributed by the run's own proposals) or of the whole
 * outbox (`runId` omitted: every entry, unattributed, as a proposal only).
 * The argument object carries a `runId` key only when one was given, so
 * the whole-outbox request crosses IPC as exactly `{}`.
 *
 * # Errors
 * Rejects with `invalid-request` if `runId` names no remembered run or a
 * run that has not ended; `outbox-invalid`/`outbox-unavailable` if the
 * whole-outbox inventory cannot run; `workspace-unavailable` if no
 * workspace is active for a whole-outbox request.
 */
export async function candidatesList(runId?: string): Promise<Candidate[]> {
  return invoke('candidates_list', runId === undefined ? {} : { runId })
}

// -- Slice 5b: approval, publication, and the Catalog listing --

/**
 * [`omnifrons_domain::publication::ArtifactState`], as it crosses IPC
 * (`docs/spike-log.md` § Slice 5b): the ten closed state tokens HAP-001's
 * signal mapping spells, exactly, and nothing else (HAP-001-R26) --
 * mirroring `dto.rs`'s `ArtifactStateTag`. Transcribed verbatim wherever a
 * surface shows one (`docs/target-architecture.md` invariant 8).
 */
export type ArtifactState =
  | 'candidate'
  | 'published-local'
  | 'registered'
  | 'provider-synced'
  | 'registration-pending'
  | 'refused'
  | 'integrity-mismatch'
  | 'duplicate-publication'
  | 'outbox-escape'
  | 'outbox-linked'

/** [`omnifrons_domain::publication::ProviderState`], as it crosses IPC: the record's `provider_state`. */
export type ProviderState = 'pending' | 'synced' | 'failed' | 'unavailable'

/**
 * This device's own availability observation for a publication
 * (HAP-001-R27, issues #269 and #364): `local` when this device verified
 * the bytes (its journal's `published-local`, or a hydrate it remembers)
 * and they still verify by digest at its own device asset path,
 * `remote-only` when the provider holds them (`synced`) and this device
 * has no verified copy there, `unknown` otherwise -- never inferred from a
 * file's existence or from the record alone.
 */
export type Availability = 'local' | 'remote-only' | 'unknown'

/**
 * Why a record's provider state is not `synced`, as a closed set
 * (`dto.rs`'s `ProviderReasonTag`): `no-remote` (the local-directory
 * provider never confirms), `unprovisioned-secret` (no provider session:
 * the user signs in with `proton-drive auth login`), `provider-unapproved`
 * (the approved program changed: approve it again in the provider settings),
 * `provider-unavailable` (retry later), `provider-failed` (a refusal), `locator-broken` (the
 * provider copy and the device copy are both gone: terminal), `other` (a
 * token this version does not know).
 */
export type ProviderReason =
  | 'no-remote'
  | 'unprovisioned-secret'
  | 'provider-unapproved'
  | 'provider-unavailable'
  | 'provider-failed'
  | 'locator-broken'
  | 'other'

/**
 * The act-as identity an artifact approval binds (HAP-001-R22, TM-001-R7):
 * the device-local user, as an opaque wire token -- the one actor this
 * shell can bind an approval to.
 */
export type ActAs = 'device-local-user'

/**
 * An artifact approval id, as it crosses IPC: 16 lowercase hex characters
 * (a derived `u64` does not survive a JSON number's 53-bit mantissa, so it
 * is a string on the wire, the same convention the executable
 * {@link ApprovalId} uses).
 * Opaque: never parsed by the renderer.
 */
export type ArtifactApprovalId = string

/** A publication identity, as it crosses IPC: 64 hex characters. Opaque. */
export type PublicationId = string

/**
 * AEC-001's `ref` for an artifact (HAP-001 § Definitions, "Portable
 * reference"): `{ kind: 'artifact', id: <publication identity>, locator:
 * <artifact Catalog identity> }`. `locator` is `<asset root id>/<publication
 * hex>` -- display-only text the renderer never resolves as a path, a link,
 * or an address, and never a device path.
 */
export interface PortableReference {
  kind: 'artifact'
  id: PublicationId
  locator: string
}

/**
 * `artifact_approve`'s payload (`docs/spike-log.md` § Slice 5b): the
 * identity-bound facts the approval surface showed (HAP-001-R22) --
 * `name` the entry as `candidates_list` listed it, `displayName` the
 * sanitized record name (HAP-001-R24), the digest's short form, size,
 * detected type, class, the attribution -- plus the destination asset
 * root identity, the act-as identity, and the derived ids. Mirrors
 * `ArtifactApprovalDto` field-for-field. Never a device path.
 */
export interface ArtifactApproval {
  approvalId: ArtifactApprovalId
  publicationId: PublicationId
  /**
   * The run whose run-end inventory listed the candidate; `null` for an
   * approval made from the whole-outbox inventory (`artifactApprove` with
   * `runId` null, spike slice 5c), which lists without a run -- the run
   * subdirectory such an entry sits under, if any, is a location fact its
   * `name` carries, never provenance (HAP-001-R11).
   */
  runId: string | null
  name: string
  displayName: string
  sha256Short: string
  size: number
  detectedType: string
  class: ArtifactClass
  attribution: Attribution
  assetRootId: string
  actAs: ActAs
  approvedAt: number
  /**
   * The publication whose `outbox-escape` preserved these bytes
   * (HAP-001-R18), for an approval {@link recoveryApprove} made; `null` for
   * every outbox approval (spike slice 5e).
   *
   * A **location fact**, never provenance: the record this approval
   * registers carries `producer: unattributed`, because nothing about a
   * recovery entry attributes it to a run (HAP-001-R11, R36). It is also
   * not the identity being registered -- HAP-001-R23 derives that from the
   * bytes the shell read, which differ from the escaped publication's
   * whenever the file behind the held handle was rewritten in place before
   * the escape was detected. A surface shows it so the user knows what they
   * are re-publishing, and states nothing further about it.
   */
  recoveredFrom: PublicationId | null
  /**
   * Whether the entry's handle is held for the publication that follows
   * (HAP-001-R17): `false` when HAP-001 D22's cap left no room for it, in
   * which case the publication re-opens the entry under the single-handle
   * discipline when its turn comes -- said on the wire rather than left
   * silent (spike slice 5c). The approval stands either way.
   */
  handleHeld: boolean
}

/**
 * One publication, as `artifact_publish` returns it and `publications_list`
 * lists it (`docs/spike-log.md` § Slice 5b): the publication identity, its
 * state, the portable reference once `registered` (HAP-001-R24; `null`
 * before), the record's provider state and Catalog identity once a record
 * exists, the sanitized display names (the request's, plus aliases later
 * identical publications added), and this device's own availability
 * observation. Mirrors `PublicationDto` field-for-field. Never a device
 * path.
 */
export interface Publication {
  publicationId: PublicationId
  state: ArtifactState
  reference: PortableReference | null
  providerState: ProviderState | null
  /** Why the provider state is not `synced`; `null` when it is, and before a record exists. */
  providerReason: ProviderReason | null
  catalogId: string | null
  names: string[]
  availability: Availability
}

/**
 * The frame `artifact_publish`'s `onState` channel carries on every
 * transition, in order (proposed AEC-001 kind `artifact.state`;
 * HAP-001-R35): adjacently tagged like {@link AgentEvent}, mirroring
 * `dto.rs`'s `ArtifactStateFrame` -- a separate one-kind frame on the
 * publish command's own channel, never a member of the adapter channel's
 * `AgentEvent` union, which the Rust side never sends it on. Never a
 * path; the event observes and controls nothing.
 */
export type ArtifactStateFrame = {
  kind: 'artifact-state'
  payload: {
    publicationId: PublicationId
    state: ArtifactState
    providerState: ProviderState | null
    /** Why the provider state is not `synced`; `unprovisioned-secret` tells "sign in" from an ordinary pending upload. */
    providerReason?: ProviderReason | null
  }
}

/**
 * Approve one candidate for publication, by the run id (or `null`), the
 * entry name exactly as `candidatesList` listed it, and the entry's full
 * 64-hex digest -- the row's own `Candidate.sha256`, the identity fact the
 * shell listed, never a typed value or a proposal's digest
 * (`docs/spike-log.md` § Slice 5b). With a run id the shell looks the entry
 * up in its own run-end inventory; with `runId` null (spike slice 5c) the
 * entry is one the whole-outbox inventory listed -- at the outbox root, or
 * under a run subdirectory no remembered run's inventory covers -- and the
 * shell re-opens it once under the single-handle discipline, requires the
 * digest taken from that handle to equal the request's, and approves it
 * as unattributed with no run and no launch provenance (HAP-001-R11, R15,
 * R16, R22). Either way the shell refuses a digest that does not match, a
 * refused entry, or a class other than `generated-heavy`, and the returned
 * approval carries the identity-bound facts the surface showed. Invokes
 * `artifact_approve` with exactly `{ runId, name, sha256 }` -- the `runId`
 * key present and `null` for the whole-outbox path; no path-shaped key.
 *
 * # Errors
 * Rejects with `refused` (an entry that cannot be approved, or a digest
 * that does not match its inventory), `destination-invalid` (the project
 * declares no asset root), `work-area-invalid`, `invalid-request` (an
 * unknown run or name, a digest that is not 64 hex characters, or, with
 * `runId` null, an entry of a run the shell still remembers with its
 * inventory: "approve it through that run id"), `outbox-invalid`,
 * `run-active` (a supervised process is still running), or
 * `workspace-unavailable`; and, with `runId` null, `integrity-mismatch`
 * (the re-opened entry's digest differs from the request's: it changed
 * since it was listed), `outbox-escape` (not a regular file inside the
 * outbox), or `outbox-linked` (a link count above one).
 */
export async function artifactApprove(
  runId: string | null,
  name: string,
  sha256: string,
): Promise<ArtifactApproval> {
  return invoke('artifact_approve', { runId, name, sha256 })
}

/**
 * Publish a previously approved candidate, streaming every state
 * transition to `onState` (`docs/spike-log.md` § Slice 5b, HAP-001-R35).
 *
 * Creates a fresh `Channel<ArtifactStateFrame>`, wires its `onmessage` to
 * `onState`, and invokes `artifact_publish` with exactly `{ approvalId,
 * onState }` -- the `harnessSpawn` pattern. Resolves with the publication
 * as the transaction left it: `registered` with its reference, or
 * `registration-pending` with none.
 *
 * # Errors
 * A failure emits its own state frame once, then rejects with the
 * matching code: `integrity-mismatch`, `duplicate-publication` (its
 * `detail` the existing record's two ids), `outbox-escape`,
 * `outbox-linked`, `refused`, `destination-invalid`, `work-area-invalid`,
 * `catalog-corrupt` (the Catalog has lines this version cannot read;
 * {@link catalogRepairPreview} says which -- since spike slice 5e, where a
 * corrupt catalog stopped rendering `catalog-unavailable`),
 * `catalog-unavailable` (a Catalog that could not be read or written at
 * all), `invalid-request` (a malformed or unrecorded approval id),
 * `run-active` (a supervised process is still running), or
 * `workspace-unavailable`.
 */
export async function artifactPublish(
  approvalId: ArtifactApprovalId,
  onState: (frame: ArtifactStateFrame) => void,
): Promise<Publication> {
  const channel = new Channel<ArtifactStateFrame>()
  channel.onmessage = onState

  return invoke('artifact_publish', { approvalId, onState: channel })
}

/**
 * Every publication of the active project after the shell's restart
 * replay (`docs/spike-log.md` § Slice 5b, HAP-001-R29): the Catalog's
 * records with this device's own availability, plus any
 * `registration-pending` recovery could not complete. A fresh project is
 * `[]`.
 *
 * # Errors
 * Rejects with `catalog-corrupt` (the Catalog has lines this version cannot
 * read; spike slice 5e re-mapped this case off `catalog-unavailable`),
 * `catalog-unavailable` (it could not be read or written at all),
 * `work-area-invalid`, or `workspace-unavailable` if no workspace is
 * active.
 */
export async function publicationsList(): Promise<Publication[]> {
  return invoke('publications_list')
}

// -- Slice 5c: the guidance-note installer --

/**
 * The closed set of files the installer manages (`docs/spike-log.md` §
 * Slice 5c), mirroring `dto.rs`'s `ManagedFileKindDto`: `guidance` is the
 * project's agent guidance file -- a user-named Markdown file at the
 * workspace root, `AGENTS.md` by default -- carrying HAP-001's fixed note
 * (HAP-001-R42, D18); `ignore` is the fixed `.gitignore` at the root,
 * carrying the one outbox ignore rule.
 */
export type GuidanceKind = 'guidance' | 'ignore'

/**
 * The managed block's state in the file, mirroring `dto.rs`'s
 * `ManagedStatusTag` -- the token only: `absent` (no block, or no file),
 * `current` (this template version, intact), `outdated` (an earlier
 * version, or this version rendered for another outbox path, intact),
 * `modified` (edited inside its sentinels: neither replaced nor removed),
 * `malformed` (the sentinels are not one intact pair).
 */
export type ManagedStatus = 'absent' | 'current' | 'outdated' | 'modified' | 'malformed'

/**
 * What a guidance command did or would do, mirroring `dto.rs`'s
 * `GuidanceActionTag`: a preview or an apply reports `insert`, `replace`,
 * or `no-op`; a removal reports `remove` and a restore `restore`.
 */
export type GuidanceAction = 'insert' | 'replace' | 'no-op' | 'remove' | 'restore'

/**
 * Why `guidance_preview` and `guidance_apply` would refuse a managed file
 * whatever it holds, mirroring `dto.rs`'s `GuidanceWriteRefusalTag`:
 * `outbox-is-project-root` (the outbox is declared as the project root, so
 * no block is built for it; the shell rejects either command with
 * `guidance-outbox-is-project-root`).
 */
export type GuidanceWriteRefusal = 'outbox-is-project-root'

/** A snapshot id, as it crosses IPC: 16 lowercase hex characters. Opaque: never parsed by the renderer. */
export type SnapshotId = string

/**
 * `guidance_status`'s payload (`docs/spike-log.md` § Slice 5c): the managed
 * file's name at the workspace root, whether it exists, the block's state,
 * the template version an apply would write, the file's full 64-hex digest
 * -- what an apply or a removal binds to; `null` while the file does not
 * exist -- beside its short form, the snapshot counts, and `writeRefusal`:
 * why preview and apply would refuse the file whatever it holds, or `null`
 * when they may write it. Under a refusal an intact block still reads as
 * `outdated`: it is one an earlier version wrote, not one an apply would
 * update. Mirrors `GuidanceStatusDto` field-for-field. Never a device path.
 */
export interface GuidanceStatus {
  kind: GuidanceKind
  file: string
  exists: boolean
  managed: ManagedStatus
  templateVersion: string
  fileSha256: string | null
  fileSha256Short: string | null
  snapshots: number
  pinned: number
  writeRefusal: GuidanceWriteRefusal | null
}

/**
 * `guidance_preview`'s payload (`docs/spike-log.md` § Slice 5c): the
 * proposal the user disposes of (HAP-001 D18) -- the block exactly as it
 * would be written, in the file's own line ending (`proposed`: display-only
 * text, never inserted as markup and never read as an instruction), the
 * action an apply would take, the file's full digest an apply must bind
 * to (`null` for an absent file) beside its short form, and the short
 * digest of the whole file afterwards. Mirrors `GuidancePreviewDto`
 * field-for-field. Never a device path.
 */
export interface GuidancePreview {
  kind: GuidanceKind
  file: string
  action: GuidanceAction
  proposed: string
  fileSha256: string | null
  fileSha256Short: string | null
  resultSha256Short: string
}

/**
 * The payload of `guidance_apply`, `guidance_remove`, and
 * `guidance_restore` (`docs/spike-log.md` § Slice 5c): what was done, the
 * snapshot taken before the write (`null` for a no-op), and the short
 * digest of the whole file afterwards (`null` once the file was removed, or
 * a snapshot of an absent file was restored). Mirrors `GuidanceAppliedDto`
 * field-for-field. Never a device path.
 */
export interface GuidanceApplied {
  kind: GuidanceKind
  file: string
  action: GuidanceAction
  snapshotId: SnapshotId | null
  resultSha256Short: string | null
}

/**
 * One snapshot, as `guidance_snapshots` lists it (`docs/spike-log.md` §
 * Slice 5c): its id, the kind and file it recorded, whether the file
 * existed, the short digest and size of the bytes recorded, the instant as
 * ms since the epoch, and whether it is pinned. Mirrors `SnapshotDto`
 * field-for-field. Never a device path.
 */
export interface Snapshot {
  id: SnapshotId
  kind: GuidanceKind
  file: string
  existed: boolean
  sha256Short: string
  size: number
  takenAt: number
  pinned: boolean
}

/**
 * The target of a guidance command as it crosses IPC: the `file` key is
 * present only when a file was named, so a request for the `ignore` kind
 * -- which always manages `.gitignore` and takes no file -- crosses as
 * exactly `{ kind: 'ignore' }` (the `candidatesList` discipline: the key
 * absent, not `undefined`).
 */
function guidanceTarget(kind: GuidanceKind, file: string | undefined): Record<string, unknown> {
  return file === undefined ? { kind } : { kind, file }
}

/**
 * The managed file's state (`docs/spike-log.md` § Slice 5c). Read-only:
 * nothing is written or snapshotted. Invokes `guidance_status` with exactly
 * `{ kind, file }`, or `{ kind }` when no file is named (the shell defaults
 * the guidance file to `AGENTS.md`, and ignores `file` for `ignore`).
 *
 * # Errors
 * Rejects with `guidance-file-invalid` (a name outside the file-name rule,
 * or a file that is not a regular UTF-8 file within the size bound),
 * `outbox-invalid` (the policy declaring the outbox path could not be
 * loaded), `work-area-invalid`, `snapshot-unavailable`, or
 * `workspace-unavailable` if no workspace is active. Both kinds under an
 * outbox declared as the project root still answer: no block is current
 * there, so an intact one reads as `outdated` and stays removable.
 */
export async function guidanceStatus(kind: GuidanceKind, file?: string): Promise<GuidanceStatus> {
  return invoke('guidance_status', guidanceTarget(kind, file))
}

/**
 * The proposal: what `guidanceApply` would write (HAP-001 D18; the system
 * proposes, the user disposes). Read-only: nothing is written or
 * snapshotted. Invokes `guidance_preview` with exactly `{ kind, file }`, or
 * `{ kind }` when no file is named.
 *
 * # Errors
 * Rejects with `guidance-file-invalid`, `guidance-block-modified`,
 * `guidance-block-malformed`, `guidance-outbox-is-project-root` (either
 * kind under an outbox declared as the project root),
 * `outbox-invalid`, `work-area-invalid`, or `workspace-unavailable` if no
 * workspace is active.
 */
export async function guidancePreview(kind: GuidanceKind, file?: string): Promise<GuidancePreview> {
  return invoke('guidance_preview', guidanceTarget(kind, file))
}

/**
 * The approved write (HAP-001-R42, D18): the managed block inserted or
 * replaced, after a snapshot of the current file, bound to `fileSha256` --
 * the full 64-hex digest the surface showed, or `null` for a file it showed
 * as absent; never a typed value. Invokes `guidance_apply` with exactly
 * `{ kind, file, fileSha256 }`, or `{ kind, fileSha256 }` when no file is
 * named (the `ignore` kind).
 *
 * # Errors
 * Rejects with `guidance-file-changed` (the file's digest, or its absence,
 * differs from `fileSha256`: nothing written), `guidance-file-invalid`,
 * `guidance-block-modified`, `guidance-block-malformed`,
 * `guidance-outbox-is-project-root` (either kind under an outbox declared
 * as the project root: nothing written), `snapshot-unavailable`,
 * `outbox-invalid`, `work-area-invalid`,
 * `invalid-request` (a `fileSha256` that is not 64 hex characters),
 * `run-active` (a supervised process is still running), or
 * `workspace-unavailable`.
 */
export async function guidanceApply(
  kind: GuidanceKind,
  file: string | undefined,
  fileSha256: string | null,
): Promise<GuidanceApplied> {
  return invoke('guidance_apply', { ...guidanceTarget(kind, file), fileSha256 })
}

/**
 * The removal of the lines Omnifrons owns -- the managed block and one
 * adjacent blank line, and the file itself when Omnifrons created it --
 * after a snapshot, bound to `fileSha256` like `guidanceApply`. Invokes
 * `guidance_remove` with exactly `{ kind, file, fileSha256 }`, or
 * `{ kind, fileSha256 }` when no file is named.
 *
 * # Errors
 * Rejects with `guidance-unmanaged` (the file carries no managed block),
 * `guidance-file-changed`, `guidance-file-invalid`,
 * `guidance-block-modified`, `guidance-block-malformed`,
 * `snapshot-unavailable`, `work-area-invalid`, `invalid-request`,
 * `run-active`, or `workspace-unavailable`.
 */
export async function guidanceRemove(
  kind: GuidanceKind,
  file: string | undefined,
  fileSha256: string | null,
): Promise<GuidanceApplied> {
  return invoke('guidance_remove', { ...guidanceTarget(kind, file), fileSha256 })
}

/**
 * Every snapshot of `kind` for the active project, newest first
 * (`docs/spike-log.md` § Slice 5c). Read-only. Invokes `guidance_snapshots`
 * with exactly `{ kind }`.
 *
 * # Errors
 * Rejects with `snapshot-unavailable` (the store could not be read, or a
 * manifest is corrupt, which fails the whole listing), `work-area-invalid`,
 * or `workspace-unavailable` if no workspace is active.
 */
export async function guidanceSnapshots(kind: GuidanceKind): Promise<Snapshot[]> {
  return invoke('guidance_snapshots', { kind })
}

/**
 * Pin or unpin a snapshot: a pinned snapshot is never pruned. Invokes
 * `guidance_pin` with exactly `{ id, pinned }` and resolves with the
 * snapshot as it now stands.
 *
 * # Errors
 * Rejects with `guidance-unmanaged` (no snapshot with that id is recorded
 * for this project), `snapshot-unavailable`, `work-area-invalid`,
 * `invalid-request` (an id that is not 16 hex characters), or
 * `workspace-unavailable`.
 */
export async function guidancePin(id: SnapshotId, pinned: boolean): Promise<Snapshot> {
  return invoke('guidance_pin', { id, pinned })
}

/**
 * Restore a snapshot: the current state of the snapshot's file is
 * snapshotted first, then the recorded bytes are written back (or the file
 * removed, for a snapshot of an absent file), bound to `fileSha256` -- the
 * full digest of the snapshot's file as the surface showed it, or `null`
 * for a file it showed as absent. Invokes `guidance_restore` with exactly
 * `{ id, fileSha256 }`.
 *
 * # Errors
 * Rejects with `guidance-unmanaged` (no snapshot with that id),
 * `guidance-file-changed`, `guidance-file-invalid`, `snapshot-unavailable`
 * (the store could not be read, or the snapshot's bytes fail its manifest
 * digest), `work-area-invalid`, `invalid-request`, `run-active`, or
 * `workspace-unavailable`.
 */
export async function guidanceRestore(
  id: SnapshotId,
  fileSha256: string | null,
): Promise<GuidanceApplied> {
  return invoke('guidance_restore', { id, fileSha256 })
}

// -- Slice 5d: wrong-root detection, `misplaced`, and its three remedies --

/**
 * The output discipline the active scope reports (`docs/spike-log.md` §
 * Slice 5d, HAP-001-R33), mirroring `dto.rs`'s `OutputDisciplineTag`:
 * `enforced` only under `sandbox-enforced` scope whose declared write set
 * is the project root, `advisory` under every other mode.
 *
 * Neither value says a write inside the project but outside the outbox is
 * prevented -- it never is, in any mode. That is HAP-001-R34's disclosure,
 * carried as text on every report.
 */
export type OutputDiscipline = 'enforced' | 'advisory'

/**
 * `wrongroot_status`'s payload (`docs/spike-log.md` § Slice 5d): the
 * output-discipline label, the scope mode it was derived from -- the
 * weakest any registered adapter declares -- every disclosure HAP-001-R33
 * and R34 fix, and whether a scan has run in this session with how many
 * findings it left standing. Mirrors `WrongRootStatusDto` field-for-field.
 * Never a device path.
 *
 * `disclosures` is never empty: an `enforced` report carries HAP-001-R34's
 * line alone, an `advisory` one carries R33's beside it. The strings are
 * the contract's own honesty about what is *not* prevented, carried as
 * text so a consumer states them verbatim rather than composing its own.
 */
export interface WrongRootStatus {
  outputDiscipline: OutputDiscipline
  scopeMode: ScopeMode
  disclosures: string[]
  scanned: boolean
  findings: number
}

/**
 * The output-discipline report and whether a scan has run
 * (`docs/spike-log.md` § Slice 5d; HAP-001-R33, R34). Read-only: it starts
 * no scan and moves no file. Invokes `wrongroot_status` with no arguments.
 *
 * # Errors
 * Never rejects in the shell's own implementation -- the `Promise` matches
 * every other wrapper's shape -- so a rejection here is a transport
 * failure, not a catalogue code.
 */
export async function wrongRootStatus(): Promise<WrongRootStatus> {
  return invoke('wrongroot_status')
}

/**
 * `wrongroot_scan`'s payload (`docs/spike-log.md` § Slice 5d): what the
 * walk saw, counts only -- the findings themselves come from
 * {@link misplacedList}. Mirrors `MisplacedScanDto` field-for-field.
 * No name and no path rides this shape.
 *
 * `truncated` is `true` when the walk stopped at its own bound (the shell's
 * `MAX_SCANNED_ENTRIES`/`MAX_SCAN_DEPTH`) rather than reaching the end of
 * the project: the counts are then a partial view and the list is
 * incomplete, which a consumer must say rather than imply completeness.
 */
export interface ScanSummary {
  scanned: number
  findings: number
  ignored: number
  excluded: number
  unreadable: number
  truncated: boolean
}

/**
 * Scan the active workspace root for output written outside the outbox
 * (`docs/spike-log.md` § Slice 5d; HAP-001-R32, R43, R44) and remember the
 * findings for {@link misplacedList}. Observation only: nothing is moved,
 * copied, recorded or held, and a live run does not freeze it -- the
 * run-end scan is this same body. Invokes `wrongroot_scan` with no
 * arguments.
 *
 * # Errors
 * Rejects with `scan-failed` (the project root could not be walked, so no
 * verdict is claimed for it), `outbox-invalid` (the classification policy
 * declaring the outbox could not be loaded), `work-area-invalid` (the
 * ignore ledger could not be opened or read), or `workspace-unavailable`
 * if no workspace is active.
 */
export async function wrongRootScan(): Promise<ScanSummary> {
  return invoke('wrongroot_scan')
}

/**
 * [`omnifrons_domain::wrong_root::Remedy`], as it crosses IPC
 * (HAP-001-R32): the closed set of three, in the order HAP-001 §
 * Wrong-root detection and remedies lists them, and nothing else. Mirrors
 * `dto.rs`'s `RemedyTag`.
 *
 * Quarantine is the only one that removes the original.
 */
export type Remedy = 'quarantine' | 'publish' | 'ignore'

/**
 * Why a file is `misplaced` (HAP-001-R32), mirroring `dto.rs`'s wire token
 * for `WrongRootReason`: one arm in this slice -- the file sits inside the
 * project but outside the project's outbox. A *tracked* path is not a
 * reason here: a finding the project's classification policy calls
 * `git-tracked` is filtered out before a reason is ever assigned
 * (`docs/spike-log.md` § Slice 5d, D1).
 */
export type WrongRootReason = 'in-project-outside-outbox'

/**
 * One `misplaced` file, as `misplaced_list` returns it
 * (`docs/spike-log.md` § Slice 5d): the project-relative name it was found
 * at -- producer-supplied text, plain text only, never resolved as a path
 * and never used to build a link by the renderer -- the facts taken from
 * its own handle, why it is misplaced, and the remedies HAP-001-R32 offers
 * for this row. Mirrors `MisplacedDto` field-for-field. Never a device
 * path (RCS-001-R14).
 *
 * `remedies` is the row's own list: a consumer offers exactly what it
 * carries, never a set of its own.
 */
export interface MisplacedRow {
  name: string
  size: number
  /**
   * The full 64-hex content digest: the identity fact
   * {@link misplacedRemedy} names the finding by, so a remedy is chosen
   * from the row itself -- identity evidence, not a secret, under the same
   * TM-001-R7 display precedent as `Evidence.sha256`.
   */
  sha256: string
  sha256Short: string
  detectedType: string
  class: ArtifactClass
  reason: WrongRootReason
  remedies: Remedy[]
}

/**
 * Every finding the last scan left standing (`misplaced_list`), in walk
 * order; empty when no scan has run in this session. Read-only: listing
 * moves nothing. Invokes `misplaced_list` with no arguments.
 *
 * # Errors
 * Never rejects in the shell's own implementation -- the findings are read
 * from shell state, so a rejection here is a transport failure, not a
 * catalogue code.
 */
export async function misplacedList(): Promise<MisplacedRow[]> {
  return invoke('misplaced_list')
}

/**
 * What a remedy actually did, mirroring `dto.rs`'s `RemedyOutcomeTag`:
 * `quarantined` -- the file was moved into the product's quarantine
 * directory, outside any workspace (RCS-001-R10), and is gone from the
 * project; `copied-to-outbox` -- the file's bytes were copied into the
 * outbox as a new unattributed entry and the original was left exactly
 * where it was found (HAP-001-R28), with nothing published until that
 * entry is approved like any other; `ignored` -- the decision was recorded
 * against the file's name and digest, and the file was not touched.
 */
export type RemedyOutcome = 'quarantined' | 'copied-to-outbox' | 'ignored'

/**
 * The fixed token qualifying a remedy's outcome (`docs/spike-log.md` §
 * Slice 5d): which move ran, or why the original was kept. Never free text
 * and never a path.
 *
 * `renamed` is the handle-anchored rename on one volume; `renamed-unverified`
 * is that same rename after which the destination could not be re-opened and
 * digested, so the move happened and only its verification did not (it
 * carries `originalKept: false`, because a rename removes the original name
 * whatever the verification then found); `different-volume`,
 * `rename-unsupported` and `rename-failed` name the fallback the copy path
 * took, with the original removed after it; `unlink-failed`,
 * `original-already-gone`, `original-changed-during-the-move` and
 * `identity-check-unavailable` are the four cases where the copy stands and
 * the **original was kept** -- HAP-001-R19's residual, disclosed rather
 * than closed.
 *
 * Nine tokens, matching `quarantine_detail` in
 * `src-tauri/src/ipc/wrong_root.rs` arm for arm. The wire types this field
 * as a plain string, so a consumer must still have an answer for a token
 * this union does not name.
 */
export type RemedyDetail =
  | 'renamed'
  | 'renamed-unverified'
  | 'different-volume'
  | 'rename-unsupported'
  | 'rename-failed'
  | 'unlink-failed'
  | 'original-already-gone'
  | 'original-changed-during-the-move'
  | 'identity-check-unavailable'

/**
 * `misplaced_remedy`'s payload (`docs/spike-log.md` § Slice 5d): one shape
 * for all three remedies -- which one ran, what it did, and, for the two
 * that produce something, the logical name of what was produced beside its
 * digest. Mirrors `MisplacedRemedyDto` field-for-field.
 *
 * `name` is a quarantined file's sanitized name or the new outbox entry's
 * name, one component either way, and `null` for the ignore remedy, which
 * produces nothing.
 *
 * `originalKept` says whether **this remedy removed the original**, and
 * nothing beyond that. It is `false` for a quarantine that took the
 * original name away -- the handle-anchored `renamed`, `renamed-unverified`
 * (a rename removes the name whatever the verification then found), and
 * the `different-volume` / `rename-unsupported` / `rename-failed` copy
 * paths that unlink after copying -- and `true` for publish, for ignore,
 * and for each of {@link RemedyDetail}'s four residual details. `true` is
 * therefore **not** a report that the file is still in the project: three
 * of those four (`original-already-gone`,
 * `original-changed-during-the-move`, `identity-check-unavailable`) say
 * the opposite or say nothing at all, which is why the surface renders it
 * as "this remedy did not remove the original" rather than as "the
 * original is still in the project" (R1-004). The earlier wording here --
 * "whether the file is still in the project: `false` only for a quarantine
 * that completed the move" -- was the same claim the UI dropped, and it
 * contradicted both {@link RemedyDetail} above and `formatOriginalKept`
 * below it (R3-041).
 *
 * Every one of `name`, `sha256`, `originalKept` and `detail` is nullable
 * on the wire, so a consumer states the absence rather than assuming a
 * value. Never a device path (RCS-001-R14).
 */
export interface MisplacedRemedy {
  remedy: Remedy
  outcome: RemedyOutcome
  name: string | null
  sha256: string | null
  originalKept: boolean | null
  detail: RemedyDetail | null
}

/**
 * Run one of HAP-001-R32's three remedies over the finding named by `name`
 * and `sha256` -- the project-relative name and the full 64-hex digest the
 * last scan reported, taken from the row itself and never from anything
 * typed. Nothing happens without this explicit choice, and nothing outside
 * the row's own `remedies` is ever offered. Invokes `misplaced_remedy` with
 * exactly `{ name, sha256, remedy }`; never a path (RCS-001-R14).
 *
 * The digest binds the request exactly as `artifactApprove` binds a
 * candidate: a name the last scan never reported, or reported at other
 * bytes, is `misplaced-unknown` and nothing moves.
 *
 * # Errors
 * Rejects with `misplaced-unknown` (no scan reported that file at that
 * digest, or nothing sits at that name any more), `refused` (a fact bound
 * at scan time stopped holding: not a regular file, the name no longer
 * holds the opened file, the content changed), `quarantine-unavailable`
 * (the quarantine directory could not be used, resolves inside a
 * registered workspace root, could not be made owner-only, or the move
 * failed), `outbox-unavailable` (the publish remedy's copy-in could not
 * create its entry, or an entry of that name already holds other bytes),
 * `outbox-invalid` (the classification policy could not be loaded),
 * `outbox-linked` (the misplaced file's link count is greater than one, so
 * HAP-001-R20's hard-link refusal applies to it as it does to an outbox
 * entry -- reachable from **both** the quarantine and the publish remedy,
 * since each opens the file through `open_misplaced`, and additionally from
 * the publish remedy's own copy-in), `work-area-invalid` (the ignore ledger
 * could not be opened, read or written), `invalid-request` (a digest that is
 * not 64 hex characters, or a name that is not project-relative),
 * `run-active` (a supervised process is still running), or
 * `workspace-unavailable` if no workspace is active.
 *
 * Ten codes; `src-tauri/src/ipc/wrong_root.rs` reaches exactly these.
 */
export async function misplacedRemedy(
  name: string,
  sha256: string,
  remedy: Remedy,
): Promise<MisplacedRemedy> {
  return invoke('misplaced_remedy', { name, sha256, remedy })
}

// -- Slice 5e: catalog repair and recovery re-approval --

/**
 * Which repair rule would drop a Catalog line (`docs/spike-log.md` § Slice
 * 5e, D1), mirroring `dto.rs`'s `RepairRuleTag`: the two rules that delete
 * no registration, and nothing else.
 *
 * `duplicate-record` is the **later** of two `record` lines carrying one
 * publication identity -- the surviving line still registers it --
 * and `dangling-alias` is an `alias` no **earlier** `record` line carries,
 * which is a display name attached to nothing at the point the Catalog's
 * own reader meets it. The third rule, a `record` whose `catalogId`
 * disagrees with its identity, is **refused** and never applied
 * (HAP-001-R39): it is the only line registering that artifact, so it
 * arrives as a {@link RepairRefusal} instead.
 */
export type RepairRule = 'duplicate-record' | 'dangling-alias'

/**
 * Why a Catalog line refuses the whole repair (`docs/spike-log.md` § Slice
 * 5e), mirroring `dto.rs`'s `RepairRefusalTag`: **three** tokens, never
 * dropped, because the Catalog is synchronized, portable, untrusted
 * content (HAP-001-R40).
 *
 * - `catalog-id-mismatch`: a `record` whose `catalogId` is not
 *   `<assetRootId>/<publicationId>` (HAP-001-R39).
 * - `duplicate-across-asset-roots`: a `record` carrying a `publicationId`
 *   an earlier `record` already carries, under a **different**
 *   `assetRootId`. Two `catalogId`s, so two registered artifacts:
 *   dropping the later one deletes the second asset root's registration,
 *   which is the one thing a repair may never do. It is the token
 *   `duplicate-record` is *not*, and telling them apart is the whole
 *   point -- the rule drops the later of two lines that register **one**
 *   artifact; this refusal is the case where they register two.
 * - `unparsable`: a line this version cannot decode.
 *
 * This set is closed by `dto.rs` and not by this file. It drifted once
 * already -- the Rust added `duplicate-across-asset-roots`, this union did
 * not, and the surface's exhaustive switch fell through and rendered the
 * wire token raw (R1-001 / R1-002 / R1-011). `harness.test.ts` now reads
 * the enum out of `dto.rs` and fails on any difference, in either
 * direction, rather than switching this union over its own members.
 */
export type RefusalReason =
  | 'catalog-id-mismatch'
  | 'duplicate-across-asset-roots'
  | 'unparsable'

/**
 * One line {@link catalogRepair} would drop, named by its **one-based
 * number** and never by its content (HAP-001-R40, RCS-001-R14). Mirrors
 * `CatalogRepairDropDto` field-for-field.
 *
 * `publicationId` is the identity the line names when this version can
 * parse it as 64 hex characters, and `null` for a dangling alias whose
 * identity is not -- which is exactly why no record carries it.
 */
export interface RepairDrop {
  line: number
  rule: RepairRule
  publicationId: PublicationId | null
}

/** One line that refuses the repair, named the same way. Mirrors `CatalogRepairRefusalDto`. */
export interface RepairRefusal {
  line: number
  reason: RefusalReason
}

/**
 * `catalog_repair_preview`'s answer (`docs/spike-log.md` § Slice 5e): what
 * a repair would drop, what refuses it, and the digest the apply has to be
 * given back. Mirrors `CatalogRepairPreviewDto` field-for-field. Never a
 * device path, and never a line's content.
 *
 * `repairable` is `true` only when `refusals` is empty and `drops` is not:
 * the shell's own `RepairPlan::is_repairable`, carried as a fact rather
 * than recomputed by a consumer.
 */
export interface CatalogRepairPreview {
  sha256: string
  repairable: boolean
  drops: RepairDrop[]
  refusals: RepairRefusal[]
  keptRecords: number
}

/**
 * `catalog_repair`'s answer (`docs/spike-log.md` § Slice 5e): the binding
 * the request carried, the digest the catalog now has, and the two counts.
 * Mirrors `CatalogRepairedDto` field-for-field.
 *
 * Never a path: the pre-repair copy of `originalSha256`'s bytes lives in
 * the product work area, which is device configuration and never crosses
 * IPC (HAP-001-R5). Nothing lists or restores that copy either.
 */
export interface CatalogRepaired {
  originalSha256: string
  sha256: string
  droppedLines: number
  keptRecords: number
}

/**
 * One recovery entry (`docs/spike-log.md` § Slice 5e, HAP-001-R18): the
 * bytes a publication held when its outbox path stopped naming them, kept
 * in the product work area so that what was digested and approved
 * survives. Mirrors `RecoveryEntryDto` field-for-field. Never a path.
 *
 * `sha256` is the digest the entry is **filed under** -- a locator, not a
 * verified fact. `usable` is the probe's own answer: `false` when the entry
 * did not open as a regular file with a link count of one (in which case
 * `size` is `null` too), and `false` when the bytes at that name no longer
 * hash to it. {@link recoveryApprove} re-verifies from its own handle
 * whatever this said.
 *
 * `recoveredFrom` is the publication whose `outbox-escape` wrote the entry,
 * read from this device's journal and never inferred from the file name;
 * `recoveredAt` is when that step was journaled, in milliseconds since the
 * epoch.
 *
 * `displayName` is the name the re-publication would register and write
 * this under, and `class` the project policy's verdict on that name beside
 * the type and size read from the entry's own handle -- the two facts that
 * decide what lands on disk and whether the approval is allowed at all
 * (R1-004). `class` is `null` for an entry whose probe yielded nothing to
 * classify, the same fact `size: null` reports.
 *
 * **The listing is this device's, not the active project's** (R1-005). The
 * work area holding these entries is device configuration and its journal
 * is one per device, so `recoveryList` returns every entry the device
 * holds whatever workspace is active -- including entries an escape wrote
 * under another project. {@link recoveryApprove} then registers the bytes
 * into the project that is active **now**, under that project's identity
 * and asset root.
 */
export interface RecoveryEntry {
  sha256: string
  size: number | null
  recoveredFrom: PublicationId
  recoveredAt: number
  displayName: string
  class: ArtifactClass | null
  usable: boolean
}

/**
 * What a repair of the active project's Catalog would drop, and the digest
 * {@link catalogRepair} has to be given back (`docs/spike-log.md` § Slice
 * 5e; HAP-001-R23, R39, R40). Read-only: nothing is copied or rewritten,
 * and a live run does not freeze it -- seeing what is wrong is not a write.
 * Invokes `catalog_repair_preview` with no arguments.
 *
 * It **reads the whole Catalog**, under the publication surface lock, for
 * the length of the replay (R1-009): not against staleness but against
 * tearing, since a replay racing an append reads a half-written line and
 * reports the Catalog corrupt. Read-only is a statement about what it
 * writes, never about what it reads or what it holds while reading.
 *
 * # Errors
 * Rejects with `catalog-unavailable` (the project has no catalog, or it
 * could not be read) or `workspace-unavailable` if no workspace is active.
 * A **corrupt** catalog is not an error here: previewing it is the whole
 * point, and the refused lines come back in `refusals`.
 */
export async function catalogRepairPreview(): Promise<CatalogRepairPreview> {
  return invoke('catalog_repair_preview')
}

/**
 * Apply the repair to the bytes `sha256` names (`docs/spike-log.md` § Slice
 * 5e, D2): the preview's own digest, which the shell compares against the
 * catalog as it stands and refuses with `catalog-changed` when it has
 * moved. The catalog is copied into the product work area before a byte is
 * rewritten. Invokes `catalog_repair` with exactly `{ sha256 }`; never a
 * path.
 *
 * # Errors
 * Rejects with `run-active` (a supervised process is still running -- this
 * is a write to project content, so the shell refuses it like every other
 * one), `invalid-request` (a digest that is not 64 hex characters),
 * `work-area-invalid` (the work area failed its check, or the pre-repair
 * copy could not be written into it), `catalog-changed` (the file is no
 * longer those bytes: nothing was rewritten), `repair-refused` (a line may
 * not be dropped, nothing may be dropped, or the rules would not yield a
 * readable catalog), `catalog-unavailable` (the catalog could not be read
 * or written), or `workspace-unavailable` if no workspace is active.
 *
 * Seven codes; `src-tauri/src/ipc/catalog_repair.rs` reaches exactly these.
 */
export async function catalogRepair(sha256: string): Promise<CatalogRepaired> {
  return invoke('catalog_repair', { sha256 })
}

/**
 * Every recovery entry this device's journal knows about, earliest first
 * (`docs/spike-log.md` § Slice 5e, HAP-001-R18). Read-only: listing opens
 * each entry once to take its facts and holds **no handle** afterwards --
 * unlike {@link recoveryApprove}, which keeps one for the publication that
 * follows -- and a live run does not freeze it. Invokes `recovery_list`
 * with no arguments.
 *
 * It is not lock-free, and this used to read as though it were (R1-009):
 * `recovery_list_for` takes the publication surface lock for the length of
 * the journal replay, as every reader of that surface does, so a listing
 * is serialized against a publication in progress. "Holds nothing" was
 * about handles and was said as though it were about locks.
 *
 * An entry on disk that no `outbox-escape` step of this device's journal
 * names is not listed and is not approvable -- fail-closed rather than
 * attributing bytes nobody can account for.
 *
 * # Errors
 * Rejects with `work-area-invalid` (the work area failed its check, or the
 * publication journal could not be read), `outbox-invalid` (the
 * classification policy could not be loaded -- the listing carries each
 * entry's class, so it loads the policy the approval classifies against),
 * or `workspace-unavailable` if no workspace is active. The last one is
 * idle rather than a failure, and the panel says so separately (R1-007).
 */
export async function recoveryList(): Promise<RecoveryEntry[]> {
  return invoke('recovery_list')
}

/**
 * Approve one recovery entry for re-publication (`docs/spike-log.md` §
 * Slice 5e; HAP-001-R18, R22, D3): a fresh, explicit, per-artifact act that
 * no standing policy covers. `digest` is the digest the entry is filed
 * under, taken from the row itself and never from anything typed. Invokes
 * `recovery_approve` with exactly `{ digest }`; never a path.
 *
 * The shell opens the entry once without following a link, digests it from
 * that handle, and refuses with `integrity-mismatch` unless what it read is
 * the name the journal attests to.
 *
 * **One digest, not two** (slice 5e review, R1-006 / R3-069). This took a
 * second, `sha256`, described as "the digest the listing showed" -- but a
 * {@link RecoveryEntry} carries exactly one digest and it *is* the name, so
 * this function's only caller passed `entry.sha256` as both and the shell's
 * two comparisons were one comparison made twice. The shape was
 * {@link artifactApprove}'s, where `name` and `sha256` are independent
 * facts about an outbox entry; a recovery entry's name is its digest, so it
 * has no second fact to bind to. Staleness is caught where it is real: the
 * surface re-binds its open block to the entry's digest on every refetch,
 * and the shell re-derives from its own handle regardless.
 *
 * The approval that comes back goes to the **existing**
 * {@link artifactPublish}, unchanged. Its `publicationId` is derived from
 * the bytes that were read, which is not always the escaped publication's;
 * that publication travels as {@link ArtifactApproval.recoveredFrom}, a
 * location fact and never provenance.
 *
 * # Errors
 * Rejects with `run-active` (a supervised process is still running),
 * `invalid-request` (a digest that is not 64 hex characters, or a derived
 * approval id already recorded), `work-area-invalid` (the work area failed
 * its check, or the journal could not be read or written),
 * `recovery-unknown` (no `outbox-escape` of this device's journal wrote
 * that entry, or it could not be opened at all), `outbox-invalid` (the
 * classification policy could not be loaded -- reached from
 * `policy_store.load`, which `recovery_approve_for`'s own `# Errors` list
 * omits), `destination-invalid` (the project declares no asset root),
 * `refused` (the entry is not a regular file, its link count is greater
 * than one, or its class is not `generated-heavy`), `integrity-mismatch`
 * (the bytes read are not the digest the entry is filed under), or
 * `workspace-unavailable` if no workspace is active.
 *
 * Nine codes; `src-tauri/src/ipc/recovery.rs` reaches exactly these.
 */
export async function recoveryApprove(digest: string): Promise<ArtifactApproval> {
  return invoke('recovery_approve', { digest })
}

// -- ADR-0005 sub-slice 1i: the agent-definition scan and verify --

/**
 * [`omnifrons_domain::definition::RootState`], as it crosses IPC: the same
 * nine states, mirroring `dto.rs`'s `RootStateTag`.
 */
export type RootState =
  | 'canonical'
  | 'claude-only'
  | 'agents-only'
  | 'identical-copies'
  | 'near-wrapper'
  | 'host-extras'
  | 'conflict'
  | 'unsafe'
  | 'none'

/**
 * [`omnifrons_domain::warnings::WarningCode`], as it crosses IPC: the same
 * nine tokens, mirroring `dto.rs`'s `WarningCodeTag` (for example
 * `AncestorExposure`'s own `"ancestor_exposure"` becomes
 * `"ancestor-exposure"` on the wire).
 */
export type DefinitionWarningCode =
  | 'ancestor-exposure'
  | 'ancestor-shadowing'
  | 'child-not-mentioned'
  | 'host-imports'
  | 'host-imports-boundary'
  | 'extra-host-file'
  | 'size-codex'
  | 'size-antigravity'
  | 'generated-state-dir'

/**
 * One warning on an agent root, as it crosses IPC. Mirrors `WarningDto`
 * field-for-field: the closed code, the hosts it names, and its fixed
 * detail text.
 */
export interface DefinitionWarning {
  code: DefinitionWarningCode
  hosts: string[]
  detail: string
}

/**
 * One identity file found at an agent root, as it crosses IPC. Mirrors
 * `IdentityFileDto` field-for-field: `kind` is the file's own name (for
 * example `"AGENTS.md"`, `".claude/CLAUDE.md"`); `symlink` is the link's
 * own target when this file is a symlink and `null` otherwise -- also
 * `null` for an irregular file, exactly like a regular file's own
 * `symlink`; `sha256` is `null` for an irregular file too, since only a
 * regular file's content is ever hashed.
 */
export interface DefinitionIdentityFile {
  kind: string
  sha256: string | null
  bytes: number
  symlink: string | null
}

/**
 * One agent's skills-index status, as it crosses IPC. Mirrors `SkillsDto`
 * field-for-field: the discovered, indexed, missing, and dangling skill
 * names, and whether precedence between duplicate indexes was observed.
 */
export interface DefinitionSkills {
  discovered: string[]
  indexed: string[]
  missing: string[]
  dangling: string[]
  precedence: boolean
}

/**
 * [`omnifrons_domain::nesting::Parent`], as it crosses IPC: an internally
 * tagged `{ kind: 'root', path }` or `{ kind: 'outside', path }` -- mirrors
 * `dto.rs`'s `ParentDto`, the same shape {@link Attribution} already uses
 * for a closed, path-carrying enum.
 */
export type DefinitionParent = { kind: 'root'; path: string } | { kind: 'outside'; path: string }

/**
 * One discovered agent root, as it crosses IPC. Mirrors `AgentDto`
 * field-for-field: its own path, classification state, identity files, an
 * optional title, its parent relation (`null` at the scan root), nested
 * agent paths below it, whether consent is required, its skills-index
 * status, and its warnings.
 */
export interface DefinitionAgent {
  path: string
  state: RootState
  identityFiles: DefinitionIdentityFile[]
  title: string | null
  parent: DefinitionParent | null
  nested: string[]
  consentRequired: boolean
  skills: DefinitionSkills
  warnings: DefinitionWarning[]
}

/**
 * An agent root above the scan root, as it crosses IPC. Mirrors
 * `AncestorDto` field-for-field: its path, the identity files found there,
 * and `hostExtras` -- host-specific files the ancestor carries beyond the
 * identity files (this port's own extension; the prototype's own
 * `ANCESTOR` key set has no such key).
 */
export interface DefinitionAncestor {
  path: string
  identityFiles: string[]
  hostExtras: string[]
}

/**
 * `definitionStatus`'s payload, schema `"omnifrons.definition-scan/1"`.
 * Mirrors `DefinitionStatusDto` field-for-field: the scanned workspace
 * root, the agent roots above it, and every discovered agent root.
 */
export interface DefinitionStatus {
  schema: string
  root: string
  ancestors: DefinitionAncestor[]
  agents: DefinitionAgent[]
}

/**
 * `definitionVerify`'s payload, schema `"omnifrons.definition-verify/1"`.
 * Mirrors `DefinitionVerifyDto` field-for-field: the verified target's own
 * display path, its classification state, whether it is canonical, and
 * every problem found. Unlike the prototype this wraps, carries no
 * `backups` key -- this port keeps snapshots in its own store.
 */
export interface DefinitionVerify {
  schema: string
  agent: string
  state: RootState
  canonical: boolean
  problems: string[]
}

/**
 * The active workspace's agent-definition scan (ADR-0005 sub-slice 1h):
 * every discovered agent root, the agent roots above it, and each root's
 * identity files, skills-index status, and warnings. Schema
 * `"omnifrons.definition-scan/1"`. Read-only: nothing is written, locked,
 * or snapshotted. Invokes `definition_status` with no arguments.
 *
 * # Errors
 * Rejects with `workspace-unavailable` if no workspace is active,
 * `scan-failed` if the workspace could not be walked at all, or
 * `definition-invalid` if the walk's own result is internally
 * inconsistent (unreachable with the real filesystem adapter).
 */
export async function definitionStatus(): Promise<DefinitionStatus> {
  return invoke('definition_status')
}

/**
 * A verification of one agent directory inside the active workspace
 * (ADR-0005 sub-slice 1h): its classification state, whether it is
 * canonical, and every problem found. Schema
 * `"omnifrons.definition-verify/1"`. Read-only: nothing is written,
 * locked, or snapshotted. Invokes `definition_verify` with `{ agent }`.
 *
 * `agent` is a clean relative POSIX path inside the active workspace;
 * `"."` (the default) is the workspace root itself. The response's `agent`
 * is the verified target's absolute display path.
 *
 * # Errors
 * As {@link definitionStatus}, plus `invalid-request` if `agent` is not a
 * workspace directory (bad syntax, missing, a file, or a symlinked
 * directory).
 */
export async function definitionVerify(agent: string = '.'): Promise<DefinitionVerify> {
  return invoke('definition_verify', { agent })
}

/** `dto.rs`'s `FingerprintDto` tags: one input or target file's state as a plan fingerprinted it. */
export type DefinitionFingerprintKind = 'sha256' | 'symlink' | 'irregular' | 'absent'

/** Mirrors `FingerprintDto`: tagged by `kind`. */
export type DefinitionFingerprint =
  | { kind: 'sha256'; hex: string }
  | { kind: 'symlink'; target: string }
  | { kind: 'irregular' }
  | { kind: 'absent' }

/** `dto.rs`'s `OperationDto` tags: the four writes a plan can hold. */
export type DefinitionOperationTag =
  | 'write-agents'
  | 'write-generated'
  | 'write-wrapper'
  | 'write-block'

/**
 * How a planned block write treats the block already in the file; mirrors
 * `dto.rs`'s `BlockModeDto`.
 */
export type DefinitionBlockMode = 'append' | 'replace' | 'migrate-legacy'

/** Mirrors `OperationDto`: tagged by `op`. `after` and `body` are SHA-256 hex digests. */
export type DefinitionOperation =
  | { op: 'write-agents'; path: string; source: string; before: DefinitionFingerprint; after: string }
  | {
      op: 'write-generated'
      path: string
      templateVersion: string
      answersDigest: string
      before: DefinitionFingerprint
      after: string
    }
  | { op: 'write-wrapper'; path: string; before: DefinitionFingerprint; after: string }
  | {
      op: 'write-block'
      path: string
      mode: DefinitionBlockMode
      body: string
      before: DefinitionFingerprint
      after: string
    }

/** Mirrors `BlockDiffDto`: the lines of the block a plan adds, replaces or migrates. */
export interface DefinitionBlockDiff {
  path: string
  before: string[]
  after: string[]
}

/** `dto.rs`'s `NoticeDto` tags. */
export type DefinitionNoticeKind = 'portable-agent-folder'

/** Mirrors `NoticeDto`: something a dry run reports without acting on it. */
export type DefinitionNotice = { kind: 'portable-agent-folder'; path: string }

/** `dto.rs`'s `DefinitionPreviewOutcomeDto` tags. */
export type DefinitionPreviewOutcomeKind = 'planned' | 'refused'

/** Mirrors `DefinitionPreviewOutcomeDto`. */
export type DefinitionPreviewOutcome =
  | {
      kind: 'planned'
      planId: string
      workspace: string
      operations: DefinitionOperation[]
      blockDiff: DefinitionBlockDiff | null
      notices: DefinitionNotice[]
    }
  | { kind: 'refused'; code: string; message: string }

/**
 * `definitionPreview`'s payload, schema `"omnifrons.definition-preview/1"`.
 * `agent` is the target's absolute display path.
 */
export interface DefinitionPreview {
  schema: string
  agent: string
  outcome: DefinitionPreviewOutcome
}

/** `dto.rs`'s `DefinitionApplyOutcomeDto` tags. */
export type DefinitionApplyOutcomeKind = 'applied' | 'noop' | 'refused'

/** Mirrors `AppliedFileDto`: one file an apply wrote; `snapshot` is the way back. */
export interface DefinitionAppliedFile {
  path: string
  before: DefinitionFingerprint
  after: string | null
  snapshot: string | null
}

/** Mirrors `DefinitionApplyOutcomeDto`. */
export type DefinitionApplyOutcome =
  | { kind: 'applied'; planId: string; record: string; files: DefinitionAppliedFile[] }
  | { kind: 'noop'; planId: string }
  | { kind: 'refused'; code: string; message: string }

/** `definitionApply`'s payload, schema `"omnifrons.definition-apply/1"`. */
export interface DefinitionApply {
  schema: string
  agent: string
  outcome: DefinitionApplyOutcome
}

/**
 * The request a preview is planned from, and an apply must repeat: the
 * shell re-plans from it and compares the result with the plan id.
 */
export interface DefinitionPlanRequest {
  /** A clean relative POSIX path inside the active workspace; `"."` is the root itself. */
  agent: string
  /** The explicit consent a nested definition needs. */
  nestedConsent: boolean
  /** Which file wins a conflict; `null` leaves the choice unmade. */
  canonicalFrom: 'CLAUDE.md' | 'AGENTS.md' | null
  /** Also write a `GEMINI.md` wrapper. */
  withGemini: boolean
}

/**
 * A dry run of adapting one agent directory (ADR-0005 decision 3): the
 * operations, the block diff and the plan id an apply must name. Nothing is
 * written. Invokes `definition_preview` with the request's four fields.
 *
 * A refused plan resolves with `outcome.kind === 'refused'`; only a request
 * the shell cannot answer at all rejects.
 *
 * # Errors
 * As {@link definitionVerify}, plus `run-active` and `snapshot-unavailable`.
 */
export async function definitionPreview(request: DefinitionPlanRequest): Promise<DefinitionPreview> {
  return invoke('definition_preview', {
    agent: request.agent,
    nestedConsent: request.nestedConsent,
    canonicalFrom: request.canonicalFrom,
    withGemini: request.withGemini,
  })
}

/**
 * The write a preview described, bound to its `planId`. The request must be
 * the one the preview was planned from; the shell re-plans and refuses with
 * `plan-stale` when the definition no longer matches the id.
 *
 * # Errors
 * As {@link definitionPreview}, plus `plan-stale`.
 */
export async function definitionApply(request: DefinitionPlanRequest, planId: string): Promise<DefinitionApply> {
  return invoke('definition_apply', {
    agent: request.agent,
    nestedConsent: request.nestedConsent,
    canonicalFrom: request.canonicalFrom,
    withGemini: request.withGemini,
    planId,
  })
}

// -- ADR-0005 slice 3, sub-slice 3d: creating a definition from answers --

/** Mirrors `DefinitionFieldDto`: one field of the create interview. */
export interface DefinitionField {
  /** The key of the field in the answers document. */
  key: string
  /** Whether the interview must get a confirmed answer. */
  required: boolean
  /** Whether the field holds a list of items rather than one item. */
  list: boolean
  /** The English question the form asks for this field. */
  prompt: string
}

/** Whether the user stood behind an answer; an assumption is written under `## Unconfirmed`. */
export type DefinitionAnswerStatus = 'confirmed' | 'assumption'

/** One answer: the English wording written to the file, and the user's own words (never written). */
export interface DefinitionAnswer {
  text: string
  said: string
  status: DefinitionAnswerStatus
}

/** An item of `open_decisions`: the field has no status. */
export interface DefinitionOpenDecision {
  text: string
  said: string
}

/**
 * The create answers, keyed by the field keys `definitionCreateFields`
 * returns. A field left unanswered is omitted (never `null` or an empty list).
 */
export interface DefinitionAnswers {
  role: DefinitionAnswer
  serves?: DefinitionAnswer
  deliverables: DefinitionAnswer[]
  objectives?: DefinitionAnswer[]
  authority: DefinitionAnswer[]
  sources?: DefinitionAnswer[]
  never_invent?: DefinitionAnswer[]
  tone?: DefinitionAnswer
  work_language: DefinitionAnswer
  name: DefinitionAnswer
  open_decisions?: DefinitionOpenDecision[]
}

/** Mirrors `AnswerProblemDto`: one refused part of the answers. */
export interface DefinitionAnswerProblem {
  /** The field key, an unknown key, or `answers` for the whole document. */
  field: string
  /** The item index of a list field. */
  index: number | null
  /** The item key (`text`, `said`, `status`, or an unknown key). */
  part: string | null
  /** A stable token for the problem. */
  reason: string
  /** The problem as a sentence. */
  message: string
}

/** Mirrors `ProvenanceDto`: a generated line and the user's words behind it. */
export interface DefinitionProvenance {
  line: string
  said: string[]
}

/** `dto.rs`'s `DefinitionCreatePreviewOutcomeDto` tags. */
export type DefinitionCreatePreviewOutcomeKind = 'planned' | 'refused' | 'invalid'

/** Mirrors `DefinitionCreatePreviewOutcomeDto`. */
export type DefinitionCreatePreviewOutcome =
  | {
      kind: 'planned'
      planId: string
      workspace: string
      operations: DefinitionOperation[]
      notices: DefinitionNotice[]
      provenance: DefinitionProvenance[]
    }
  | { kind: 'refused'; code: string; message: string }
  | { kind: 'invalid'; problems: DefinitionAnswerProblem[] }

/** `definitionCreatePreview`'s payload, schema `"omnifrons.definition-create-preview/1"`. */
export interface DefinitionCreatePreview {
  schema: string
  agent: string
  outcome: DefinitionCreatePreviewOutcome
}

/** `dto.rs`'s `DefinitionCreateApplyOutcomeDto` tags. */
export type DefinitionCreateApplyOutcomeKind = 'applied' | 'noop' | 'refused' | 'invalid'

/** Mirrors `DefinitionCreateApplyOutcomeDto`. */
export type DefinitionCreateApplyOutcome =
  | { kind: 'applied'; planId: string; record: string; files: DefinitionAppliedFile[] }
  | { kind: 'noop'; planId: string }
  | { kind: 'refused'; code: string; message: string }
  | { kind: 'invalid'; problems: DefinitionAnswerProblem[] }

/** `definitionCreateApply`'s payload, schema `"omnifrons.definition-create-apply/1"`. */
export interface DefinitionCreateApply {
  schema: string
  agent: string
  outcome: DefinitionCreateApplyOutcome
}

/**
 * The request a create preview is planned from, and a create apply must
 * repeat with the same answers: the shell re-plans from it and compares the
 * result with the plan id.
 */
export interface DefinitionCreateRequest {
  /** A clean relative POSIX path inside the active workspace; `"."` is the root itself. */
  agent: string
  /** The explicit consent a nested definition needs. */
  nestedConsent: boolean
  /** Also write a `GEMINI.md` wrapper. */
  withGemini: boolean
  answers: DefinitionAnswers
}

/**
 * The create interview's fields, in interview order. Invokes
 * `definition_create_fields` with no arguments.
 */
export async function definitionCreateFields(): Promise<DefinitionField[]> {
  return invoke('definition_create_fields')
}

/**
 * A dry run of creating a definition from the answers (ADR-0005 decision
 * 6): the operations, the user's words beside each generated line and the
 * plan id an apply must name. Nothing is written, and the shell keeps no
 * answers. Invokes `definition_create_preview` with the request's four fields.
 *
 * Answers that do not validate resolve with `outcome.kind === 'invalid'`
 * and a refused target with `'refused'`; only a request the shell cannot
 * answer at all rejects.
 *
 * # Errors
 * As {@link definitionVerify}.
 */
export async function definitionCreatePreview(request: DefinitionCreateRequest): Promise<DefinitionCreatePreview> {
  return invoke('definition_create_preview', {
    agent: request.agent,
    nestedConsent: request.nestedConsent,
    withGemini: request.withGemini,
    answers: request.answers,
  })
}

/**
 * The write a create preview described, bound to its `planId`. The request
 * must be the one the preview was planned from; the shell re-plans and
 * refuses with `plan-stale` when the definition no longer matches the id.
 *
 * # Errors
 * As {@link definitionCreatePreview}, plus `run-active`, `plan-stale` and `snapshot-unavailable`.
 */
export async function definitionCreateApply(
  request: DefinitionCreateRequest,
  planId: string,
): Promise<DefinitionCreateApply> {
  return invoke('definition_create_apply', {
    agent: request.agent,
    nestedConsent: request.nestedConsent,
    withGemini: request.withGemini,
    answers: request.answers,
    planId,
  })
}

// -- ADR-0005 slice 4, sub-slice 4b: the loader table in model switching --

/** `dto.rs`'s `SwitchUncertainReasonTag` tokens: why a switch check could not decide. */
export type DefinitionSwitchUncertainReason = 'unknown-host' | 'no-host-chosen'

/** `dto.rs`'s `DefinitionSwitchVerdictDto` tags. */
export type DefinitionSwitchVerdictKind = 'reaches' | 'unreached' | 'uncertain'

/** Mirrors `SwitchClaimDto`: the loader-table row a verdict rests on. A row is a claim about a host, never a guarantee. */
export interface DefinitionSwitchClaim {
  host: string
  source: string
  /** The row's access date, ISO 8601. */
  accessed: string
  status: string
}

/** Mirrors `DefinitionSwitchVerdictDto`; `line` is the shell's one-line text for the verdict. */
export type DefinitionSwitchVerdict =
  | { kind: 'reaches'; file: string; line: string; claim: DefinitionSwitchClaim }
  | {
      kind: 'unreached'
      /** The files the host loads, in the row's order. */
      expected: string[]
      /** The nearest ancestor file that blocks Claude Code's `AGENTS.md` fallback. */
      shadowedBy: { path: string; file: string } | null
      /** The fallback file selected at the root, set when `shadowedBy` is; `null` otherwise. */
      fallback: string | null
      line: string
      claim: DefinitionSwitchClaim
    }
  | { kind: 'uncertain'; reason: DefinitionSwitchUncertainReason; name: string | null; line: string }

/** Mirrors `DefinitionReferenceDto`: the canonical definition by path and digest. */
export interface DefinitionReference {
  path: string
  /** The SHA-256 of the file's bytes, hex-encoded. */
  digest: string
}

/** `definitionSwitchCheck`'s payload, schema `"omnifrons.definition-switch-check/1"`. */
export interface DefinitionSwitchCheck {
  schema: string
  adapter: string
  /** The host the verdict is about; `null` when the adapter has none and none was chosen. */
  host: string | null
  verdict: DefinitionSwitchVerdict
  /** `null` when the root holds no regular `AGENTS.md`. */
  reference: DefinitionReference | null
}

/**
 * Whether the host a model switch to `adapterId` would run reaches the
 * canonical definition from the active workspace root. `host` is the
 * loader-table host name the user chose for an adapter with none of its
 * own; it is sent as `null` when omitted. Invokes
 * `definition_switch_check` with `{ adapterId, host }`. Nothing is
 * written and nothing is restarted.
 *
 * # Errors
 * As {@link definitionStatus}, plus `invalid-request` for an unknown `adapterId`.
 */
export async function definitionSwitchCheck(adapterId: string, host?: string): Promise<DefinitionSwitchCheck> {
  return invoke('definition_switch_check', { adapterId, host: host ?? null })
}

/** Mirrors `DefinitionHostDto`: one row of the loader table. */
export interface DefinitionHost {
  name: string
  /** The files the host loads when present, in the row's order. */
  files: string[]
  /** The files the host reads only when none of `files` exists. */
  fallbackFiles: string[]
  /** The row's access date, ISO 8601. */
  accessed: string
  status: string
  source: string
}

/**
 * The loader table's hosts in table order, for the switch check's host
 * picker. Invokes `definition_hosts` with no arguments.
 */
export async function definitionHosts(): Promise<DefinitionHost[]> {
  return invoke('definition_hosts')
}

// -- Checkpoint-and-restart switching (same device) --

/** `dto.rs`'s `SwitchReasonTag`: one reason a switch is `uncertain`. */
export type SwitchReason =
  | 'run-not-terminal'
  | 'descendants-unproven'
  | 'inventory-incomplete'
  | 'workspace-changed'
  | 'previously-started'

/** `dto.rs`'s `SwitchCheckpointStateTag`: a checkpoint's HTP-001-R1 handoff state. */
export type SwitchCheckpointState = 'prepared' | 'uncertain'

/** `dto.rs`'s `SwitchOutcomeTag`: what became of a switch, as an HTP-001-R1 state. */
export type SwitchOutcome = 'claimed' | 'uncertain' | 'aborted'

/** `dto.rs`'s `SwitchInventoryGapKindTag`: where the workspace walk could not see part of the tree. */
export type SwitchInventoryGapKind =
  | 'directory-unreadable'
  | 'entry-unreadable'
  | 'name-not-utf8'
  | 'name-refused'
  | 'entry-cap-reached'
  | 'byte-budget-reached'
  | 'examined-bound-reached'

/** `dto.rs`'s `SwitchInventoryGapDto`: why a prepare's inventory is incomplete, the first gap the walk met. */
export interface SwitchInventoryGap {
  kind: SwitchInventoryGapKind
  /**
   * The root-relative entry or directory concerned (`redacted/<sha256>`
   * for a secret-shaped one); for a name that cannot be shown, its
   * directory. Absent for a kind without one, and for the workspace root.
   */
  path?: string
}

/** `switchPrepare`'s payload, schema `"omnifrons.switch-prepare/1"`. */
export interface SwitchPrepare {
  schema: string
  /** The sealed checkpoint's opaque id, for {@link switchRestart} and {@link switchCancel}. */
  checkpointId: string
  state: SwitchCheckpointState
  /** Every condition the checkpoint could not prove; empty when `state` is `prepared`. */
  reasons: SwitchReason[]
  /** The switch check for the target adapter: its verdict, `line` included, and the definition reference. */
  switchCheck: DefinitionSwitchCheck
  /**
   * The UTF-8 bytes the startup brief adds ahead of the prompt at a restart
   * over an unchanged workspace: the target's prompt is this plus the
   * prompt's own bytes. A changed workspace can grow the brief, so the
   * shell's own check at the restart stays the authority. Absent from a
   * shell that does not send it.
   */
  briefBytes?: number
  /** Why the inventory is incomplete, when the walk said. Absent for a complete inventory or an unknown cause. */
  inventoryGap?: SwitchInventoryGap
}

/** `dto.rs`'s `SwitchConsistencyDto` tags. */
export type SwitchConsistencyKind = 'consistent' | 'changed' | 'unproven'

/** How the workspace compares with the checkpoint's inventory: counts only; the names are in the brief. */
export type SwitchConsistency =
  | { kind: 'consistent' }
  | { kind: 'changed'; added: number; removed: number; modified: number }
  | { kind: 'unproven' }

/** `dto.rs`'s `SwitchRestartResultDto` tags. */
export type SwitchRestartResultKind = 'needs-review' | 'started' | 'spawn-failed'

/** What {@link switchRestart} did. */
export type SwitchRestartResult =
  /** The plan is uncertain and `startAnyway` was false: nothing was spawned and no outcome recorded. */
  | { kind: 'needs-review' }
  /** The target was spawned: follow `process` like any run; `outcome` is never `claimed` for an uncertain plan. */
  | { kind: 'started'; outcome: SwitchOutcome; process: ProcessId }
  /** The spawn failed with `error`; the switch is recorded `uncertain`. */
  | { kind: 'spawn-failed'; outcome: SwitchOutcome; error: ShellError }

/** `switchRestart`'s payload, schema `"omnifrons.switch-restart/1"`. */
export interface SwitchRestart {
  schema: string
  checkpointId: string
  /** The startup brief exactly as the target receives it ahead of the prompt: the brief capture (VP-S29). */
  brief: string
  /** Why the plan is uncertain; empty when it is ready. */
  reasons: SwitchReason[]
  consistency: SwitchConsistency
  result: SwitchRestartResult
}

/**
 * `switchCancel`'s payload, schema `"omnifrons.switch-cancel/1"`: the outcome
 * recorded, `aborted`, or `uncertain` for a switch an interrupted restart may
 * already have started.
 */
export interface SwitchCancel {
  schema: string
  checkpointId: string
  outcome: SwitchOutcome
}

/**
 * Prepare a same-device switch of the active workspace to `targetAdapter`:
 * the shell stops the live run first, if any, waits for its end, takes the
 * workspace inventory and seals the checkpoint. `chosenHost` is the
 * loader-table host for a target bound to none; it is sent as `null` when
 * omitted. Invokes `switch_prepare` with `{ targetAdapter, chosenHost }`.
 * Nothing is spawned.
 *
 * # Errors
 * `no-run-to-switch` with no run to switch from; `run-active` while a
 * switch step or a launch is in progress, or another run is still live;
 * `unknown-adapter`, `workspace-unavailable`, `inventory-unavailable`,
 * `checkpoint-store-unavailable`.
 */
export async function switchPrepare(targetAdapter: string, chosenHost?: string): Promise<SwitchPrepare> {
  return invoke('switch_prepare', { targetAdapter, chosenHost: chosenHost ?? null })
}

/**
 * Restart a prepared switch with the user's `prompt`. An `uncertain` plan
 * spawns nothing unless `startAnyway` is true; otherwise the target starts
 * through `harness_spawn`'s own launch path under `approval`, its output
 * streamed to `onFrame` like any run. Invokes `switch_restart` with
 * `{ checkpointId, prompt, approval, startAnyway, onFrame }`.
 *
 * # Errors
 * `checkpoint-unknown`, `checkpoint-unverified`, `checkpoint-malformed`,
 * `project-mismatch`, `prompt-too-large`, `inventory-unavailable`,
 * `run-active`; `checkpoint-concluded`, with the existing outcome, for a
 * switch that already has one, before anything is spawned. A spawn that
 * fails is not an error: the payload carries it.
 */
export async function switchRestart(
  checkpointId: string,
  prompt: string,
  approval: ApprovalId,
  startAnyway: boolean,
  onFrame: (frame: HarnessFrame) => void,
): Promise<SwitchRestart> {
  const channel = new Channel<HarnessFrame>()
  channel.onmessage = onFrame

  return invoke('switch_restart', { checkpointId, prompt, approval, startAnyway, onFrame: channel })
}

/**
 * Cancel a prepared switch before any spawn; the shell records `aborted`.
 * Invokes `switch_cancel` with `{ checkpointId }`.
 *
 * # Errors
 * `checkpoint-unknown`, `run-active`, `invalid-request`;
 * `checkpoint-concluded`, with the existing outcome, for a switch that came
 * to another outcome, which stays. Cancelling an `aborted` switch again
 * succeeds.
 */
export async function switchCancel(checkpointId: string): Promise<SwitchCancel> {
  return invoke('switch_cancel', { checkpointId })
}

/**
 * One pending switch, from `switch_list_pending`: `dto.rs`'s
 * `SwitchPendingRowDto`. No path, goal text or inventory crosses the wire.
 */
export type SwitchPendingRow =
  /** A checkpoint of the active project that opened: it can be restarted or cancelled. */
  | {
      kind: 'readable'
      checkpointId: string
      createdUnixSeconds: number
      outgoingAdapter: string
      targetAdapter: string
      state: SwitchCheckpointState
      /** Why the switch is uncertain; empty when `state` is `prepared`. */
      reasons: SwitchReason[]
      /** A restart of it was started and has no outcome: its target may have run, so a restart is `uncertain`. */
      started: boolean
    }
  /**
   * A checkpoint that could not be read or verified: it can never be
   * restarted. `code` is the error a restart of it answers
   * (`checkpoint-store-unavailable`, `checkpoint-malformed` or
   * `checkpoint-unverified`). `cancellable` says whether a cancel can
   * conclude it: not when its outcome or started mark could not be read,
   * since a cancel reads those first and fails the same way.
   */
  | { kind: 'unreadable'; checkpointId: string; code: ShellErrorCode; cancellable: boolean }

/** `switchListPending`'s payload, schema `"omnifrons.switch-pending/1"`: newest first, empty when none. */
export interface SwitchPending {
  schema: string
  switches: SwitchPendingRow[]
}

/**
 * The switches of the active workspace that have no outcome yet, so a
 * prepared or interrupted one can be restarted or cancelled after an app
 * restart or a renderer reload. Read-only: it takes no launch slot and
 * writes nothing. Invokes `switch_list_pending` with no arguments.
 *
 * # Errors
 * `workspace-unavailable` with no workspace picked;
 * `checkpoint-store-unavailable` when the store cannot be enumerated.
 */
export async function switchListPending(): Promise<SwitchPending> {
  return invoke('switch_list_pending')
}
