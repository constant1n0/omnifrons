import { useEffect, useRef, useState } from 'react'

import {
  providerApprove,
  providerFailureSentence,
  providerPickAndProbe,
  providerStatus,
  type ProviderProbe,
  type ProviderSetupState,
  type ProviderStatus,
} from './ipc/provider'
import { isShellError } from './ipc/harness'
import { PlainTextLine } from './PlainTextLine'

/** The state line for each closed provider state: the app's own words. */
const STATE_SENTENCES: Record<ProviderSetupState, string> = {
  'not-configured': 'Not set up: heavy assets stay in this device’s asset folder.',
  configured: 'Set up: heavy assets are uploaded to Proton Drive.',
  'approval-stale':
    'The approved program changed or its approval was revoked. Uploads and downloads are refused until you choose and approve it again.',
}

/** What the last pick or approval left to say. */
type Note = { kind: 'refused'; text: string } | { kind: 'closed' } | null

/** A closed picker is a quiet note; any other failure of the pick is its own sentence. */
function pickNote(error: unknown): Note {
  if (isShellError(error) && error.code === 'no-candidate') return { kind: 'closed' }
  return { kind: 'refused', text: providerFailureSentence(error) }
}

/**
 * The approval's `no-candidate` is not a closed picker: the shell no longer
 * knows the file that was chosen (for example after a restart), so it says
 * so, and the user chooses it again.
 */
const UNKNOWN_CANDIDATE_SENTENCE = 'The chosen file is no longer known; choose it again.'

function isUnknownCandidate(error: unknown): boolean {
  return isShellError(error) && error.code === 'no-candidate'
}

/**
 * The Proton Drive provider section (issue #269, S3, S4): the user picks
 * the `proton-drive` program with the native file picker, sees its short
 * digest and size, and approves it through the shell's executable
 * approval. The program's path never reaches this renderer; a changed or
 * revoked file reads as stale and must be approved again. Omnifrons never
 * touches Proton credentials: the user signs in with `proton-drive auth
 * login` themselves, outside the app.
 */
export function ProviderSection() {
  const [status, setStatus] = useState<ProviderStatus | null>(null)
  const [readFailed, setReadFailed] = useState(false)
  const [probe, setProbe] = useState<ProviderProbe | null>(null)
  const [busy, setBusy] = useState(false)
  const [note, setNote] = useState<Note>(null)
  const mounted = useRef(true)

  useEffect(() => {
    mounted.current = true
    providerStatus().then(
      (answer) => {
        if (!mounted.current) return
        setStatus(answer)
        setReadFailed(false)
      },
      () => {
        if (mounted.current) setReadFailed(true)
      },
    )
    return () => {
      mounted.current = false
    }
  }, [])

  const choose = () => {
    setBusy(true)
    setNote(null)
    providerPickAndProbe().then(
      (picked) => {
        if (!mounted.current) return
        setBusy(false)
        setProbe(picked)
      },
      (error: unknown) => {
        if (!mounted.current) return
        setBusy(false)
        // A failed (or closed) re-pick leaves no earlier pick behind: the
        // Approve button must never approve a file the user is no longer
        // looking at.
        setProbe(null)
        setNote(pickNote(error))
      },
    )
  }

  const approve = () => {
    if (probe === null) return
    setBusy(true)
    setNote(null)
    providerApprove(probe.candidateId).then(
      (approved) => {
        if (!mounted.current) return
        setBusy(false)
        setProbe(null)
        setStatus(approved)
        setReadFailed(false)
      },
      (error: unknown) => {
        if (!mounted.current) return
        setBusy(false)
        if (isUnknownCandidate(error)) {
          // The dead candidate and its Approve button go; the user chooses again.
          setProbe(null)
          setNote({ kind: 'refused', text: UNKNOWN_CANDIDATE_SENTENCE })
          return
        }
        setNote({ kind: 'refused', text: providerFailureSentence(error) })
      },
    )
  }

  return (
    <section aria-labelledby="provider-heading">
      <h2 id="provider-heading">Proton Drive provider</h2>
      <p aria-label="Provider state">
        {readFailed
          ? 'The provider state could not be read.'
          : status === null
            ? 'Reading the provider state…'
            : STATE_SENTENCES[status.state]}
      </p>
      <p>
        Omnifrons never handles your Proton credentials. Sign in yourself by running &quot;proton-drive auth
        login&quot; in a terminal.
      </p>
      <button type="button" disabled={busy} onClick={choose}>
        {status?.state === 'not-configured' || status === null
          ? 'Choose proton-drive program'
          : 'Choose another proton-drive program'}
      </button>
      {probe !== null && (
        <div aria-label="Chosen program">
          <p>
            Chosen file: SHA-256 starts with <PlainTextLine text={probe.sha256Short} />, {probe.size} bytes.
          </p>
          <p>Approving lets Omnifrons run exactly this file. If the file changes, approve it again.</p>
          <button type="button" disabled={busy} onClick={approve}>
            Approve this program
          </button>
        </div>
      )}
      {note?.kind === 'refused' && (
        <p role="alert">
          <PlainTextLine text={note.text} />
        </p>
      )}
      {note?.kind === 'closed' && <p role="status">No file was chosen.</p>}
    </section>
  )
}

export default ProviderSection
