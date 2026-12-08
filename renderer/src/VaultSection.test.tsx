// The vault section (T2 of `odd/tasks/vault-diagnostics.md`, S2): choose or
// change the vault folder with the native picker, and see its path and
// state. The shell refuses a folder inside a workspace.

import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'

import type { Vault } from './ipc/vault'
import { VaultSection } from './VaultSection'

afterEach(() => {
  clearMocks()
})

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

const NONE = vault({ state: 'not-configured', displayPath: null })

function mount(state: Vault | null, onPicked: (picked: Vault) => void = vi.fn(), readFailed = false) {
  render(<VaultSection vault={state} readFailed={readFailed} onPicked={onPicked} />)
  return onPicked
}

function stateLine(): string {
  return screen.getByLabelText('Vault state').textContent ?? ''
}

describe('VaultSection', () => {
  it('says no vault is chosen and offers the picker', () => {
    mount(NONE)

    const region = screen.getByRole('region', { name: 'Vault' })
    expect(within(region).getByLabelText('Vault folder').textContent).toBe('No vault folder is chosen.')
    expect(stateLine()).toBe('Not configured: nothing is blocked.')
    expect(screen.getByRole('button', { name: 'Choose vault folder' })).toBeTruthy()
  })

  it.each([
    [vault({ state: 'checking' }), 'Checking the vault…'],
    [vault({ state: 'clear' }), 'Clear: every note is local and readable.'],
    [vault({ state: 'blocked', notes: [{ path: 'a.md', reason: 'cloud-only' }], totalNotes: 1 }), 'Blocked: 1 note is not local and readable.'],
    [vault({ state: 'blocked', notes: [], totalNotes: 0, incomplete: 'entry-cap-reached' }), 'Blocked: the listing is incomplete.'],
    [vault({ state: 'blocked', notes: [{ path: 'a.md', reason: 'cloud-only' }, { path: 'b.md', reason: 'unreadable' }], totalNotes: 7 }), 'Blocked: 7 notes are not local and readable.'],
    [vault({ state: 'unavailable', unavailable: 'not-usable' }), 'Unavailable: the vault cannot be checked.'],
  ])('shows the path and the state of a configured vault (%#)', (state, sentence) => {
    mount(state)

    expect(screen.getByLabelText('Vault folder').textContent).toBe('/home/someone/vault')
    expect(stateLine()).toBe(sentence)
    expect(screen.getByRole('button', { name: 'Change vault folder' })).toBeTruthy()
    expect(screen.queryByRole('button', { name: 'Choose vault folder' })).toBeNull()
  })

  it('shows a path as plain text, never as markup', () => {
    mount(vault({ displayPath: '/home/<b>x</b>\u001b[31m' }))

    const line = screen.getByLabelText('Vault folder')
    expect(line.querySelector('b')).toBeNull()
    expect(line.textContent).toBe('/home/<b>x</b>[31m')
  })

  it('treats a state it could not read as unknown, never as clear', () => {
    mount(null, vi.fn(), true)

    expect(stateLine()).toBe('The vault state could not be read.')
    expect(screen.getByRole('button', { name: 'Choose vault folder' })).toBeTruthy()
  })

  it('says it is still reading before the first answer, and does not call that a failure', () => {
    mount(null)

    expect(stateLine()).toBe('Reading the vault state…')
  })

  it('picks a folder through vault_pick and hands the answer up', async () => {
    const picked = vault({ state: 'blocked', notes: [{ path: 'a.md', reason: 'cloud-only' }], totalNotes: 1 })
    const commands: string[] = []
    mockIPC((cmd) => {
      commands.push(cmd)
      return picked
    })
    const onPicked = mount(NONE)

    fireEvent.click(screen.getByRole('button', { name: 'Choose vault folder' }))

    await waitFor(() => expect(onPicked).toHaveBeenCalledWith(picked))
    expect(commands).toEqual(['vault_pick'])
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('disables the picker while the dialog is open', async () => {
    let finish: (answer: Vault) => void = () => {}
    mockIPC(() => new Promise<Vault>((resolve) => { finish = resolve }))
    mount(NONE)

    fireEvent.click(screen.getByRole('button', { name: 'Choose vault folder' }))

    await waitFor(() => expect((screen.getByRole('button', { name: 'Choose vault folder' }) as HTMLButtonElement).disabled).toBe(true))
    finish(vault({ state: 'clear' }))
    await waitFor(() => expect((screen.getByRole('button', { name: 'Choose vault folder' }) as HTMLButtonElement).disabled).toBe(false))
  })

  it.each([
    ['vault-inside-workspace', 'That folder is inside a workspace. Choose a folder outside every workspace.'],
    ['vault-inside-work-area', 'That folder is inside the Omnifrons work area. Choose another folder.'],
    ['vault-contains-workspace', 'That folder holds a workspace. Choose a folder that holds none.'],
    ['vault-contains-work-area', 'That folder holds the Omnifrons work area. Choose another folder.'],
    ['vault-unusable', 'That folder cannot be used as a vault.'],
    ['vault-config-unavailable', 'The vault could not be saved to the app configuration. Try again.'],
    ['vault-picker-unavailable', 'The folder picker or the registration did not finish, so no vault was chosen. Try again.'],
  ])('refuses %s with its fixed sentence and keeps the earlier vault shown', async (code, sentence) => {
    mockIPC(() => Promise.reject({ code, message: 'SHELL TEXT' }))
    const onPicked = mount(vault({ state: 'clear' }))

    fireEvent.click(screen.getByRole('button', { name: 'Change vault folder' }))

    expect((await screen.findByRole('alert')).textContent).toBe(`${code}: ${sentence}`)
    expect(onPicked).not.toHaveBeenCalled()
    expect(screen.getByLabelText('Vault folder').textContent).toBe('/home/someone/vault')
  })

  it('reads a vault-blocked answer, which a pick never gives, as a folder that could not be chosen', async () => {
    mockIPC(() => Promise.reject({ code: 'vault-blocked', message: 'SHELL TEXT' }))
    mount(NONE)

    fireEvent.click(screen.getByRole('button', { name: 'Choose vault folder' }))

    expect((await screen.findByRole('alert')).textContent).toBe('vault-blocked: The vault folder could not be chosen.')
  })

  it('says a closed dialog changed nothing, without an alert', async () => {
    mockIPC(() => Promise.reject({ code: 'no-vault-selected', message: 'no folder was selected' }))
    mount(NONE)

    fireEvent.click(screen.getByRole('button', { name: 'Choose vault folder' }))

    expect((await screen.findByRole('status')).textContent).toBe('No folder was chosen. The vault is unchanged.')
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('shows another shell refusal with its code and the shell message as plain text', async () => {
    mockIPC(() => Promise.reject({ code: 'work-area-invalid', message: 'the work area\u001b[31m is invalid' }))
    mount(NONE)

    fireEvent.click(screen.getByRole('button', { name: 'Choose vault folder' }))

    expect((await screen.findByRole('alert')).textContent).toBe('work-area-invalid: the work area[31m is invalid')
  })

  it('names the command whose answer was malformed, and shows nothing of it', async () => {
    mockIPC(() => ({ schema: 'omnifrons.vault/9' }))
    const onPicked = mount(NONE)

    fireEvent.click(screen.getByRole('button', { name: 'Choose vault folder' }))

    expect((await screen.findByRole('alert')).textContent).toBe("The shell's answer to vault_pick could not be read (schema).")
    expect(onPicked).not.toHaveBeenCalled()
  })
})
