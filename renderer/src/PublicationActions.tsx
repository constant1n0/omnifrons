import { useState } from 'react'

import { artifactHydrate, artifactRetryUpload, providerFailureSentence } from './ipc/provider'
import type { Publication } from './ipc/harness'
import { PlainTextLine } from './PlainTextLine'
import { publicationAdvice } from './publicationAdvice'

interface PublicationActionsProps {
  publications: readonly Publication[]
  /** Called with the publication the shell answered after a retry or a download. */
  onUpdated: (publication: Publication) => void
}

/**
 * The publications that call for a word or an action: their provider state
 * in a fixed sentence, "Retry upload" (an explicit action, never automatic)
 * and "Download" (an explicit hydration; the bytes become visible only once
 * they verify). Names are untrusted text and go through
 * {@link PlainTextLine}; every sentence is the app's own.
 */
export function PublicationActions({ publications, onUpdated }: PublicationActionsProps) {
  /** Whether an action is running: every button waits for it (one action at a time). */
  const [busy, setBusy] = useState(false)
  const [failures, setFailures] = useState<Readonly<Record<string, string>>>({})

  const entries = publications
    .map((publication) => ({ publication, advice: publicationAdvice(publication) }))
    .filter(({ advice }) => advice.sentence !== null || advice.retry || advice.download)
  if (entries.length === 0) return null

  const run = (id: string, action: (id: string) => Promise<Publication>) => {
    setBusy(true)
    setFailures((current) => Object.fromEntries(Object.entries(current).filter(([key]) => key !== id)))
    action(id).then(
      (updated) => {
        setBusy(false)
        onUpdated(updated)
      },
      (error: unknown) => {
        setBusy(false)
        setFailures((current) => ({ ...current, [id]: providerFailureSentence(error) }))
      },
    )
  }

  return (
    <section aria-label="Publication actions">
      <ul>
        {entries.map(({ publication, advice }) => {
          const id = publication.publicationId
          return (
            <li key={id}>
              <PlainTextLine text={publication.names.join(', ')} />
              {advice.sentence !== null && <p>{advice.sentence}</p>}
              {advice.retry && (
                <button type="button" disabled={busy} onClick={() => run(id, artifactRetryUpload)}>
                  Retry upload
                </button>
              )}
              {advice.download && (
                <button type="button" disabled={busy} onClick={() => run(id, artifactHydrate)}>
                  Download
                </button>
              )}
              {failures[id] !== undefined && (
                <p role="alert">
                  <PlainTextLine text={failures[id]} />
                </p>
              )}
            </li>
          )
        })}
      </ul>
    </section>
  )
}

export default PublicationActions
