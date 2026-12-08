import { PlainTextLine } from './PlainTextLine'
import type { Vault, VaultBlockReason, VaultIncomplete, VaultUnavailable } from './ipc/vault'

/** Why a note blocks, in words. */
const REASON_SENTENCES: Record<VaultBlockReason, string> = {
  'cloud-only': 'cloud-only, not downloaded',
  unreadable: 'unreadable',
}

/** Why the listing may be missing notes (a partial listing never reads as clear). */
const INCOMPLETE_SENTENCES: Record<VaultIncomplete, string> = {
  'entry-cap-reached': 'The vault has more files than one check reads, so some notes may not be listed.',
  'directory-unreadable': 'A folder in the vault could not be read, so the notes below it were not checked.',
  'unrepresentable-name': 'A note or folder has a name that cannot be checked, so it was not listed.',
}

/** Why the vault cannot be checked at all. */
const UNAVAILABLE_SENTENCES: Record<VaultUnavailable, string> = {
  'config-unreadable': 'The vault setting could not be read. Choose the vault folder again.',
  'not-usable': 'The vault folder is missing or is not a folder any more.',
  'inside-workspace': 'The vault folder is now inside a workspace.',
  'inside-work-area': 'The vault folder is now inside the Omnifrons work area.',
  'contains-workspace': 'A workspace is now inside the vault folder.',
  'contains-work-area': 'The Omnifrons work area is now inside the vault folder.',
  'work-area-unusable': 'The Omnifrons work area could not be opened, so the vault cannot be checked against it.',
  'root-unreadable': 'The vault folder could not be listed.',
  'ignore-rules-unavailable': "The vault is a Git repository and Git's ignore rules could not be read.",
  'check-failed': 'The check ended without an answer.',
  'check-timed-out':
    'The check was still running after a minute, so the vault is treated as blocked. Check again once the vault folder responds.',
}

interface VaultBannerProps {
  /** The vault as last read, or `null` before the first read. */
  vault: Vault | null
  /** Whether the shell's answer about the vault could not be read: treated as a block, never as clear. */
  readFailed: boolean
  /** Whether a check is running. */
  busy: boolean
  /** Ask the shell to check the vault again: the only way out of the block. */
  onCheck: () => void
}

/**
 * The blocking vault banner (S3): shown at the top of the app, with no way
 * to dismiss it, while the vault is `blocked` or `unavailable` (or its
 * state could not be read), and, as a quieter status notice, while it is
 * `checking` (handoffs wait for the check). It lists the notes that block, each with its
 * reason, and offers one thing to do: check again once they are fixed.
 * Agents in the workspaces are not affected, and the banner says so.
 *
 * Note names are the user's own file names, so each goes through
 * {@link PlainTextLine}, never as markup.
 */
export function VaultBanner({ vault, readFailed, busy, onCheck }: VaultBannerProps) {
  if (!readFailed && vault?.state === 'checking') {
    // Not an alert: nothing is wrong yet and there is nothing to do but wait.
    // Still not dismissible, so the user sees why a handoff is refused
    // meanwhile.
    return (
      <div role="status">
        <h2>Checking the vault…</h2>
        <p>
          Handoffs wait until the check ends. Agents in your workspaces keep working.
        </p>
      </div>
    )
  }
  const blocked = vault?.state === 'blocked'
  const unavailable = vault?.state === 'unavailable'
  if (!readFailed && !blocked && !unavailable) return null

  const heading = readFailed
    ? 'The vault state could not be read'
    : blocked
      ? 'Vault blocked'
      : 'Vault unavailable'
  const more = vault === null ? 0 : vault.totalNotes - vault.notes.length

  return (
    <div role="alert">
      <h2>{heading}</h2>
      <p>
        Vault features and handoffs are blocked until the vault is checked again and found usable. Agents in your
        workspaces keep working.
      </p>
      {readFailed && <p>The shell&apos;s answer about the vault could not be read, so it is treated as blocked.</p>}
      {!readFailed && blocked && vault.notes.length > 0 && (
        <>
          <p>These notes are not local and readable. Download or repair them, then check again.</p>
          <ul aria-label="Blocking notes">
            {vault.notes.map((note) => (
              <li key={note.path}>
                <PlainTextLine text={note.path} />
                {`: ${REASON_SENTENCES[note.reason]}`}
              </li>
            ))}
          </ul>
          {more > 0 && <p>{`and ${more} more`}</p>}
        </>
      )}
      {!readFailed && blocked && vault.incomplete !== null && <p>{INCOMPLETE_SENTENCES[vault.incomplete]}</p>}
      {!readFailed && unavailable && vault.unavailable !== null && <p>{UNAVAILABLE_SENTENCES[vault.unavailable]}</p>}
      <button type="button" disabled={busy} onClick={onCheck}>
        Check again
      </button>
    </div>
  )
}

export default VaultBanner
