import { useState } from 'react'

import { PlainTextLine } from './PlainTextLine'
import { vaultFailure, vaultPick, type Vault, type VaultShellCode } from './ipc/vault'

/**
 * The fixed sentence for each vault code a pick can answer: the shell's own
 * message is never shown for these. `vault-blocked` is the handoff gate's,
 * which `vault_pick` never returns, so it has no entry.
 */
const PICK_SENTENCES: Record<Exclude<VaultShellCode, 'vault-blocked'>, string> = {
  'vault-inside-workspace': 'That folder is inside a workspace. Choose a folder outside every workspace.',
  'vault-inside-work-area': 'That folder is inside the Omnifrons work area. Choose another folder.',
  'vault-contains-workspace': 'That folder holds a workspace. Choose a folder that holds none.',
  'vault-contains-work-area': 'That folder holds the Omnifrons work area. Choose another folder.',
  'vault-unusable': 'That folder cannot be used as a vault.',
  'vault-config-unavailable': 'The vault could not be saved to the app configuration. Try again.',
  'vault-picker-unavailable':
    'The folder picker or the registration did not finish, so no vault was chosen. Try again.',
  'no-vault-selected': 'No folder was chosen. The vault is unchanged.',
}

/** The state line for a vault the shell answered. */
function stateSentence(vault: Vault): string {
  switch (vault.state) {
    case 'not-configured':
      return 'Not configured: nothing is blocked.'
    case 'checking':
      return 'Checking the vault…'
    case 'clear':
      return 'Clear: every note is local and readable.'
    case 'blocked':
      return vault.totalNotes === 0
        ? 'Blocked: the listing is incomplete.'
        : vault.totalNotes === 1
          ? 'Blocked: 1 note is not local and readable.'
          : `Blocked: ${vault.totalNotes} notes are not local and readable.`
    case 'unavailable':
      return 'Unavailable: the vault cannot be checked.'
  }
}

/** What the last pick left to say: nothing, a refusal, or a closed dialog. */
type PickNote =
  | { kind: 'refused'; text: string }
  | { kind: 'closed' }
  | null

function pickNote(error: unknown): PickNote {
  const failure = vaultFailure(error)
  switch (failure.kind) {
    case 'vault':
      if (failure.code === 'no-vault-selected') return { kind: 'closed' }
      return {
        kind: 'refused',
        text: `${failure.code}: ${
          failure.code === 'vault-blocked' ? 'The vault folder could not be chosen.' : PICK_SENTENCES[failure.code]
        }`,
      }
    case 'shell':
      return { kind: 'refused', text: `${failure.code}: ${failure.message}` }
    case 'malformed':
      return {
        kind: 'refused',
        text: `The shell's answer to ${failure.command} could not be read (${failure.field}).`,
      }
    case 'unexpected':
      return { kind: 'refused', text: 'The vault folder could not be chosen.' }
  }
}

interface VaultSectionProps {
  /** The vault as last read, or `null` before the first read. */
  vault: Vault | null
  /** Whether the shell's answer about the vault could not be read. */
  readFailed: boolean
  /** Called with the vault the shell answered after a folder was picked. */
  onPicked: (vault: Vault) => void
}

/**
 * The vault section (S2): one vault per user, chosen with the native folder
 * picker like a workspace and kept in the app configuration. Shows the
 * folder's path and the vault's state, and offers to choose or change the
 * folder. The shell refuses a folder inside a workspace (and the other
 * overlaps), each with its own code. The check itself, and the list of
 * notes that block, are the banner's.
 *
 * Both the path and the shell's messages are text from outside this
 * renderer, so they go through {@link PlainTextLine}.
 */
export function VaultSection({ vault, readFailed, onPicked }: VaultSectionProps) {
  const [picking, setPicking] = useState(false)
  const [note, setNote] = useState<PickNote>(null)

  const choose = () => {
    setPicking(true)
    setNote(null)
    vaultPick().then(
      (picked) => {
        setPicking(false)
        onPicked(picked)
      },
      (error: unknown) => {
        setPicking(false)
        setNote(pickNote(error))
      },
    )
  }

  const configured = vault !== null && vault.displayPath !== null
  return (
    <section aria-labelledby="vault-heading">
      <h2 id="vault-heading">Vault</h2>
      <p aria-label="Vault folder">
        {configured ? <PlainTextLine text={vault.displayPath ?? ''} /> : 'No vault folder is chosen.'}
      </p>
      <p aria-label="Vault state">
        {readFailed
          ? 'The vault state could not be read.'
          : vault === null
            ? 'Reading the vault state…'
            : stateSentence(vault)}
      </p>
      <button type="button" disabled={picking} onClick={choose}>
        {configured ? 'Change vault folder' : 'Choose vault folder'}
      </button>
      {note?.kind === 'refused' && (
        <p role="alert">
          <PlainTextLine text={note.text} />
        </p>
      )}
      {note?.kind === 'closed' && <p role="status">{PICK_SENTENCES['no-vault-selected']}</p>}
    </section>
  )
}

export default VaultSection
