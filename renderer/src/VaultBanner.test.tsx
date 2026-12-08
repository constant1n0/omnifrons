// The blocking vault banner (T2 of `odd/tasks/vault-diagnostics.md`, S3):
// "Al arrancar muestra un aviso bloqueante con la lista de archivos ...
// hasta que lo arregles y vuelvas a comprobar".

import { fireEvent, render, screen, within } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'

import type { Vault } from './ipc/vault'
import { VaultBanner } from './VaultBanner'

function vault(overrides: Partial<Vault>): Vault {
  return {
    schema: 'omnifrons.vault/1',
    displayPath: '/home/someone/vault',
    state: 'clear',
    notes: [],
    totalNotes: 0,
    incomplete: null,
    unavailable: null,
    ...overrides,
  }
}

const BLOCKED = vault({
  state: 'blocked',
  notes: [
    { path: 'journal/2026-12-01.md', reason: 'cloud-only' },
    { path: 'broken.md', reason: 'unreadable' },
  ],
  totalNotes: 2,
})

function mount(state: Vault | null, options: { readFailed?: boolean; busy?: boolean; onCheck?: () => void } = {}) {
  const onCheck = options.onCheck ?? vi.fn()
  render(<VaultBanner vault={state} readFailed={options.readFailed ?? false} busy={options.busy ?? false} onCheck={onCheck} />)
  return onCheck
}

describe('VaultBanner', () => {
  it('shows a vault being checked as a status notice that waits for the check, with nothing to dismiss or click', () => {
    mount(vault({ state: 'checking' }))

    const notice = screen.getByRole('status')
    expect(within(notice).getByRole('heading').textContent).toBe('Checking the vault…')
    expect(notice.textContent).toContain('Handoffs wait until the check ends')
    expect(notice.textContent).toContain('Agents in your workspaces keep working.')
    expect(screen.queryByRole('alert')).toBeNull()
    expect(screen.queryByRole('button')).toBeNull()
  })

  it.each([
    ['no vault', vault({ state: 'not-configured', displayPath: null })],
    ['a clear vault', vault({ state: 'clear' })],
    ['a vault not read yet', null],
  ])('shows nothing for %s', (_label, state) => {
    mount(state)

    expect(screen.queryByRole('alert')).toBeNull()
    expect(screen.queryByRole('button', { name: 'Check again' })).toBeNull()
  })

  it('lists each blocking note with its reason and says what is blocked', () => {
    mount(BLOCKED)

    const banner = screen.getByRole('alert')
    expect(within(banner).getByRole('heading').textContent).toBe('Vault blocked')
    expect(banner.textContent).toContain('Vault features and handoffs are blocked')
    const items = within(within(banner).getByRole('list', { name: 'Blocking notes' })).getAllByRole('listitem')
    expect(items.map((item) => item.textContent)).toEqual([
      'journal/2026-12-01.md: cloud-only, not downloaded',
      'broken.md: unreadable',
    ])
  })

  it('says how many more notes block than are listed', () => {
    mount(vault({ ...BLOCKED, totalNotes: 203 }))

    expect(within(screen.getByRole('alert')).getByRole('list', { name: 'Blocking notes' }).parentElement?.textContent).toContain(
      'and 201 more',
    )
  })

  it.each([
    ['entry-cap-reached', 'The vault has more files than one check reads, so some notes may not be listed.'],
    ['directory-unreadable', 'A folder in the vault could not be read, so the notes below it were not checked.'],
    ['unrepresentable-name', 'A note or folder has a name that cannot be checked, so it was not listed.'],
  ] as const)('shows why the listing may be incomplete (%s), even with no note listed', (incomplete, sentence) => {
    mount(vault({ state: 'blocked', notes: [], totalNotes: 0, incomplete }))

    const banner = screen.getByRole('alert')
    expect(banner.textContent).toContain(sentence)
    expect(within(banner).queryByRole('list', { name: 'Blocking notes' })).toBeNull()
  })

  it.each([
    ['config-unreadable', 'The vault setting could not be read. Choose the vault folder again.'],
    ['not-usable', 'The vault folder is missing or is not a folder any more.'],
    ['inside-workspace', 'The vault folder is now inside a workspace.'],
    ['inside-work-area', 'The vault folder is now inside the Omnifrons work area.'],
    ['contains-workspace', 'A workspace is now inside the vault folder.'],
    ['contains-work-area', 'The Omnifrons work area is now inside the vault folder.'],
    ['work-area-unusable', 'The Omnifrons work area could not be opened, so the vault cannot be checked against it.'],
    ['root-unreadable', 'The vault folder could not be listed.'],
    ['ignore-rules-unavailable', "The vault is a Git repository and Git's ignore rules could not be read."],
    ['check-failed', 'The check ended without an answer.'],
    ['check-timed-out', 'The check was still running after a minute, so the vault is treated as blocked. Check again once the vault folder responds.'],
  ] as const)('says why an unavailable vault cannot be checked (%s)', (unavailable, sentence) => {
    mount(vault({ state: 'unavailable', unavailable }))

    const banner = screen.getByRole('alert')
    expect(within(banner).getByRole('heading').textContent).toBe('Vault unavailable')
    expect(banner.textContent).toContain(sentence)
    expect(banner.textContent).toContain('Vault features and handoffs are blocked')
  })

  it('shows a state it could not read as a block too, because the shell is not trusted to have cleared it', () => {
    mount(null, { readFailed: true })

    const banner = screen.getByRole('alert')
    expect(within(banner).getByRole('heading').textContent).toBe('The vault state could not be read')
    expect(screen.getByRole('button', { name: 'Check again' })).toBeTruthy()
  })

  it('has no way to dismiss it, and Check again asks for a check once', () => {
    const onCheck = mount(BLOCKED)

    expect(screen.queryByRole('button', { name: /close|dismiss/i })).toBeNull()
    expect(screen.getAllByRole('button')).toHaveLength(1)
    fireEvent.click(screen.getByRole('button', { name: 'Check again' }))
    expect(onCheck).toHaveBeenCalledTimes(1)
  })

  it('disables Check again while a check runs', () => {
    mount(BLOCKED, { busy: true })

    expect((screen.getByRole('button', { name: 'Check again' }) as HTMLButtonElement).disabled).toBe(true)
  })

  it('shows note names as plain text, never as markup or control characters', () => {
    mount(
      vault({
        state: 'blocked',
        notes: [{ path: '<img src=x onerror=alert(1)>.md\u001b[31m', reason: 'cloud-only' }],
        totalNotes: 1,
      }),
    )

    const banner = screen.getByRole('alert')
    expect(banner.querySelector('img')).toBeNull()
    expect(within(banner).getByRole('listitem').textContent).toBe('<img src=x onerror=alert(1)>.md[31m: cloud-only, not downloaded')
  })
})
