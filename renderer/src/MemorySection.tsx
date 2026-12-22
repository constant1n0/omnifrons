import { useCallback, useEffect, useRef, useState } from 'react'

import { isShellError } from './ipc/harness'
import {
  MEMORY_REASON_SENTENCES,
  MEMORY_VISIBILITY_WARNING,
  memoryApprove,
  memoryConfigure,
  memoryFailureSentence,
  memoryPickAndProbe,
  memoryPublish,
  memoryReceive,
  memoryReceiveFailureSentence,
  memoryStatus,
  type MemoryBinaryState,
  type MemoryProbe,
  type MemoryStatus,
} from './ipc/memory'
import { PlainTextLine } from './PlainTextLine'

/** The line under the details for each binary state: the app's own words. */
const BINARY_SENTENCES: Record<MemoryBinaryState, string> = {
  'not-configured': 'No Engram program is approved on this device.',
  approved: 'The approved Engram program is pinned by its SHA-256.',
  'approval-stale':
    'The approved Engram program changed or its approval was revoked. Approve it again to read the memory.',
}

/** What the last action left to say. */
type Note = { kind: 'refused'; text: string } | { kind: 'closed' } | { kind: 'published' } | { kind: 'received' } | null

/** A UTC unix time as plain text: `2026-12-20 14:05 UTC`. */
function formatUtc(unixSecs: number): string {
  return `${new Date(unixSecs * 1000).toISOString().slice(0, 16).replace('T', ' ')} UTC`
}

/**
 * The approval's `no-candidate` is not a closed picker: the shell no longer
 * knows the file that was chosen (for example after a restart), so it says
 * so, and the user chooses it again.
 */
const UNKNOWN_CANDIDATE_SENTENCE = 'The chosen file is no longer known; choose it again.'

function isNoCandidate(error: unknown): boolean {
  return isShellError(error) && error.code === 'no-candidate'
}

/**
 * The Memory section (RSP-001 Profile A, delivery 1): the memory state the
 * shell derives from the approved `engram`, shown as its own state token
 * with one plain sentence for its reason. `uncertain` is shown as such, in
 * plain text: there is no colour, glyph or aggregate "synced" indicator
 * (RSP-001-R11). Omnifrons only reads: the posture is `manual`, memory moves
 * when the user runs Engram. The `engram` program's path never reaches this
 * renderer; the user picks it, sees its short digest and size, and approves
 * and pins it. The state is read fresh whenever the section opens or is
 * refreshed.
 */
export function MemorySection() {
  const [status, setStatus] = useState<MemoryStatus | null>(null)
  const [readFailed, setReadFailed] = useState(false)
  const [repository, setRepository] = useState('')
  const [project, setProject] = useState('')
  const [probe, setProbe] = useState<MemoryProbe | null>(null)
  // The first status read is in flight when the section mounts.
  const [busy, setBusy] = useState(true)
  const [note, setNote] = useState<Note>(null)
  // The slot action running: a publish or a receive (the shell runs one at a time).
  const [running, setRunning] = useState<'publish' | 'receive' | null>(null)
  const mounted = useRef(true)
  const edited = useRef(false)
  // The newest request's number: only its answer is shown, so an older
  // answer arriving late never overwrites a fresher one.
  const latest = useRef(0)

  /** Show `answer`; the fields follow the shell's configuration until the user types. */
  const adopt = useCallback((answer: MemoryStatus, force = false) => {
    setStatus(answer)
    setReadFailed(false)
    if (force || !edited.current) {
      setRepository(answer.repository ?? '')
      setProject(answer.project ?? '')
      edited.current = false
    }
  }, [])

  /** Show what a status read answered, or that it could not be read. */
  const settle = useCallback(
    (reading: Promise<MemoryStatus>, request: number) => {
      reading.then(
        (answer) => {
          if (!mounted.current || request !== latest.current) return
          setBusy(false)
          adopt(answer)
        },
        () => {
          if (!mounted.current || request !== latest.current) return
          setBusy(false)
          setReadFailed(true)
        },
      )
    },
    [adopt],
  )

  useEffect(() => {
    mounted.current = true
    latest.current += 1
    settle(memoryStatus(), latest.current)
    return () => {
      mounted.current = false
    }
  }, [settle])

  const refresh = () => {
    setBusy(true)
    setNote(null)
    latest.current += 1
    settle(memoryStatus(), latest.current)
  }

  const save = () => {
    setBusy(true)
    setNote(null)
    latest.current += 1
    const request = latest.current
    memoryConfigure(repository, project).then(
      (answer) => {
        if (!mounted.current || request !== latest.current) return
        setBusy(false)
        adopt(answer, true)
      },
      (error: unknown) => {
        if (!mounted.current || request !== latest.current) return
        setBusy(false)
        setNote({ kind: 'refused', text: memoryFailureSentence(error) })
      },
    )
  }

  const choose = () => {
    setBusy(true)
    setNote(null)
    latest.current += 1
    const request = latest.current
    memoryPickAndProbe().then(
      (picked) => {
        if (!mounted.current || request !== latest.current) return
        setBusy(false)
        setProbe(picked)
      },
      (error: unknown) => {
        if (!mounted.current || request !== latest.current) return
        setBusy(false)
        // A failed (or closed) re-pick leaves no earlier pick behind: the
        // approve button must never approve a file the user is no longer
        // looking at.
        setProbe(null)
        setNote(isNoCandidate(error) ? { kind: 'closed' } : { kind: 'refused', text: memoryFailureSentence(error) })
      },
    )
  }

  const approve = () => {
    if (probe === null) return
    setBusy(true)
    setNote(null)
    latest.current += 1
    const request = latest.current
    memoryApprove(probe.candidateId).then(
      (answer) => {
        if (!mounted.current || request !== latest.current) return
        setBusy(false)
        setProbe(null)
        adopt(answer)
      },
      (error: unknown) => {
        if (!mounted.current || request !== latest.current) return
        setBusy(false)
        if (isNoCandidate(error)) {
          // The dead candidate and its approve button go; the user chooses again.
          setProbe(null)
          setNote({ kind: 'refused', text: UNKNOWN_CANDIDATE_SENTENCE })
          return
        }
        setNote({ kind: 'refused', text: memoryFailureSentence(error) })
      },
    )
  }

  /**
   * Publish or receive on the click. Publish: the shell exports, records,
   * commits and pushes. Receive: it fetches, fast-forwards, imports and
   * records. Either answers a fresh status.
   */
  const transfer = (action: 'publish' | 'receive') => {
    setBusy(true)
    setRunning(action)
    setNote(null)
    latest.current += 1
    const request = latest.current
    const call = action === 'publish' ? memoryPublish : memoryReceive
    call().then(
      (answer) => {
        if (!mounted.current || request !== latest.current) return
        setBusy(false)
        setRunning(null)
        adopt(answer)
        setNote({ kind: action === 'publish' ? 'published' : 'received' })
      },
      (error: unknown) => {
        if (!mounted.current || request !== latest.current) return
        // The failure is shown, and the state is read again: an export
        // recorded before a refused push, or a pull before a failed
        // import, already changed it.
        setRunning(null)
        const text = action === 'publish' ? memoryFailureSentence(error) : memoryReceiveFailureSentence(error)
        setNote({ kind: 'refused', text })
        latest.current += 1
        settle(memoryStatus(), latest.current)
      },
    )
  }

  const canPublish = status !== null && !readFailed && status.repository !== null && status.binary === 'approved'

  return (
    <section aria-label="Memory">
      <h2>Memory</h2>
      <p aria-label="Memory state">
        {readFailed ? (
          'The memory state could not be read.'
        ) : status === null ? (
          'Reading the memory state…'
        ) : (
          <>
            State: <strong>{status.state}</strong>. {MEMORY_REASON_SENTENCES[status.reason]}
          </>
        )}
      </p>
      {status !== null && !readFailed && (
        <>
          <p aria-label="Memory posture">Posture: {status.posture}. Memory moves only when you run Engram yourself.</p>
          <div aria-label="Memory details">
            {status.counts !== null && (
              <p>
                Local chunks: {status.counts.localChunks}. Remote chunks: {status.counts.remoteChunks}. Pending import:{' '}
                {status.counts.pendingImport}.
              </p>
            )}
            {status.engram !== null && (
              <p>
                Engram {status.engram.version}
                {status.engram.supported ? ' (validated).' : ' (not validated by Omnifrons).'}
              </p>
            )}
            {status.repository !== null && (
              <p>
                Repository: <PlainTextLine text={status.repository} />
              </p>
            )}
            {status.project !== null && (
              <p>
                Project: <PlainTextLine text={status.project} />
              </p>
            )}
            <p>{BINARY_SENTENCES[status.binary]}</p>
            {status.lastPublishedAt !== null && <p>Last published: {formatUtc(status.lastPublishedAt)}.</p>}
          </div>
          {status.visibilityUnverified && <p aria-label="Memory visibility warning">{MEMORY_VISIBILITY_WARNING}</p>}
        </>
      )}
      <label>
        Memory repository (absolute path)
        <input
          type="text"
          value={repository}
          onChange={(event) => {
            edited.current = true
            setRepository(event.target.value)
          }}
        />
      </label>
      <label>
        Engram project
        <input
          type="text"
          value={project}
          onChange={(event) => {
            edited.current = true
            setProject(event.target.value)
          }}
        />
      </label>
      <button type="button" disabled={busy} onClick={save}>
        Save memory settings
      </button>
      <button type="button" disabled={busy} onClick={choose}>
        {status === null || status.binary === 'not-configured'
          ? 'Choose Engram program'
          : 'Choose another Engram program'}
      </button>
      <button type="button" disabled={busy} onClick={refresh}>
        Refresh
      </button>
      <button type="button" disabled={busy || !canPublish} onClick={() => transfer('publish')}>
        {running === 'publish' ? 'Publishing memory…' : 'Publish memory'}
      </button>
      <button type="button" disabled={busy || !canPublish} onClick={() => transfer('receive')}>
        {running === 'receive' ? 'Receiving memory…' : 'Receive memory'}
      </button>
      {probe !== null && (
        <div aria-label="Chosen program">
          <p>
            Chosen file: SHA-256 starts with <PlainTextLine text={probe.sha256Short} />, {probe.size} bytes.
          </p>
          <p>
            Approving checks that it answers as Engram does and lets Omnifrons run exactly this file, and only this
            file. If the file changes (for example when you update Engram), approve it again.
          </p>
          <button type="button" disabled={busy} onClick={approve}>
            Approve and pin this program
          </button>
        </div>
      )}
      {note?.kind === 'refused' && (
        <p role="alert">
          <PlainTextLine text={note.text} />
        </p>
      )}
      {note?.kind === 'closed' && <p role="status">No file was chosen.</p>}
      {note?.kind === 'published' && <p role="status">Memory published.</p>}
      {note?.kind === 'received' && <p role="status">Memory received.</p>}
    </section>
  )
}

export default MemorySection
