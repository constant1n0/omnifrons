import type { Publication } from './ipc/harness'

/** What the surface says and offers for one publication. */
export interface PublicationAdvice {
  /** One fixed sentence about the provider state, or `null` when there is nothing to say. */
  sentence: string | null
  /** Whether "Retry upload" is offered: the record is `pending` or `unavailable`. */
  retry: boolean
  /** Whether "Download" is offered: the record is `synced` and this device holds no verified copy. */
  download: boolean
}

const SENTENCES = {
  unprovisioned:
    'Not uploaded: Proton Drive is not signed in. Run "proton-drive auth login" yourself in a terminal, then retry.',
  unapproved:
    'Not uploaded: the proton-drive program changed since you approved it. Choose and approve it again in the provider settings, then retry.',
  noRemote: 'Not uploaded: no Proton Drive provider has confirmed this file.',
  pending: 'Not uploaded yet.',
  unavailable: 'Not uploaded: Proton Drive could not be reached. Retry later.',
  failed: 'Proton Drive refused this file. Retrying will not help until that changes.',
  locatorBroken: 'The file is gone from this device and from Proton Drive, so it can no longer be uploaded or downloaded.',
  remoteOnly: 'Stored in Proton Drive only. Download it to use it on this device.',
} as const

/**
 * What a publication's provider state and availability call for (HAP-001-R30,
 * R37, R27): each failure its own fixed sentence, "Retry upload" for the
 * states a retry applies to, and "Download" for a synced asset this device
 * has not verified. A record that is synced and local says nothing.
 */
export function publicationAdvice(publication: Publication): PublicationAdvice {
  const { providerState, providerReason, availability } = publication
  const download = providerState === 'synced' && availability === 'remote-only'
  switch (providerState) {
    case 'pending':
      return {
        sentence:
          providerReason === 'unprovisioned-secret'
            ? SENTENCES.unprovisioned
            : providerReason === 'provider-unapproved'
              ? SENTENCES.unapproved
              : providerReason === 'no-remote'
                ? SENTENCES.noRemote
                : SENTENCES.pending,
        retry: true,
        download: false,
      }
    case 'unavailable':
      return { sentence: SENTENCES.unavailable, retry: true, download: false }
    case 'failed':
      return {
        sentence: providerReason === 'locator-broken' ? SENTENCES.locatorBroken : SENTENCES.failed,
        retry: false,
        download: false,
      }
    case 'synced':
      return { sentence: download ? SENTENCES.remoteOnly : null, retry: false, download }
    default:
      return { sentence: null, retry: false, download: false }
  }
}
