import { useCallback, useEffect, useRef, useState } from 'react'

import { AgentPanel } from './AgentPanel'
import { ApprovalSurface } from './ApprovalSurface'
import { HarnessPanel } from './HarnessPanel'
import { onVaultRefresh, vaultCheck, vaultStatus, type Vault } from './ipc/vault'
import { PanelErrorBoundary } from './PanelErrorBoundary'
import { MemorySection } from './MemorySection'
import { ProviderSection } from './ProviderSection'
import { UntrustedText } from './UntrustedText'
import { VaultBanner } from './VaultBanner'
import { VaultSection } from './VaultSection'

/** Shown only when `untrustedContent` is omitted (`undefined`), never for an explicit empty string. */
export const DEFAULT_UNTRUSTED_CONTENT = 'No content received yet.'

interface AppProps {
  /**
   * Content from an untrusted source, rendered as plain text via UntrustedText.
   *
   * Omitting this prop (`undefined`) falls back to `DEFAULT_UNTRUSTED_CONTENT`,
   * since JavaScript default parameters only apply to `undefined`. An explicit
   * empty string is a deliberate, distinct value — it renders as empty content,
   * not as the placeholder.
   */
  untrustedContent?: string
}

/** How often the vault is read again while the shell's check of it is running. */
const VAULT_POLL_MS = 500

/** The first retry after a failed read, and the interval's ceiling after repeated failures. */
const VAULT_RETRY_BASE_MS = 500
const VAULT_RETRY_MAX_MS = 10_000

/** The wait before retrying after `failures` consecutive failed reads: 500 ms, doubling, capped at 10 s. */
function retryDelay(failures: number): number {
  return Math.min(VAULT_RETRY_BASE_MS * 2 ** Math.min(failures - 1, 5), VAULT_RETRY_MAX_MS)
}

function isTimedOut(vault: Vault | null): boolean {
  return vault !== null && vault.state === 'unavailable' && vault.unavailable === 'check-timed-out'
}

/**
 * The vault as the shell last said it, kept current without user action:
 *
 * - read at mount, and again every {@link VAULT_POLL_MS} while the shell
 *   reports it `checking` (the startup diagnostic runs off the app's start;
 *   S3), so the banner appears as soon as the answer is known, and while it
 *   reports `check-timed-out`: the walk that timed out may still answer, and
 *   the shell then replaces the timeout with that answer. A timed-out vault
 *   is polled with the failed reads' backoff (500 ms, doubling, capped at
 *   10 s), reset when the state leaves `check-timed-out`;
 * - read again when a handoff command answers `vault-blocked` and when the
 *   window regains focus: the shell re-validates a clear vault on every
 *   gated call, so it can refuse one the renderer still holds as `clear`,
 *   and the banner must say why.
 *
 * A read that fails, whatever state was held and whatever triggered it, is
 * shown as a block, never as clear, and is retried until one succeeds: after
 * 500 ms, then doubling after each consecutive failure up to 10 s, and back
 * to 500 ms after a success. Only the newest read counts: an older answer that arrives after a newer
 * one (or after a pick or a check) is dropped.
 */
function useVault() {
  const [vault, setVault] = useState<Vault | null>(null)
  const [readFailed, setReadFailed] = useState(false)
  const [busy, setBusy] = useState(false)
  /** Bumped by every read and every adopted answer; an answer applies only if it is still the latest. */
  const latest = useRef(0)
  /** Consecutive failed reads; zero after any answer. */
  const failures = useRef(0)
  /** Consecutive answers that said `check-timed-out`; zero after any other answer. */
  const timedOut = useRef(0)

  const adopt = useCallback((next: Vault) => {
    latest.current += 1
    failures.current = 0
    timedOut.current = isTimedOut(next) ? timedOut.current + 1 : 0
    setVault(next)
    setReadFailed(false)
  }, [])

  /** Read the vault's state; `applied` when the answer was adopted, else `stale` or `failed`. */
  const read = useCallback(async (): Promise<'applied' | 'stale' | 'failed'> => {
    latest.current += 1
    const mine = latest.current
    try {
      const next = await vaultStatus()
      if (mine !== latest.current) return 'stale'
      failures.current = 0
      timedOut.current = isTimedOut(next) ? timedOut.current + 1 : 0
      setVault(next)
      setReadFailed(false)
      return 'applied'
    } catch {
      if (mine !== latest.current) return 'stale'
      failures.current += 1
      setReadFailed(true)
      return 'failed'
    }
  }, [])

  useEffect(() => {
    const pending = vault === null || vault.state === 'checking' || isTimedOut(vault)
    if (!pending && !readFailed) return undefined
    let alive = true
    let timer: ReturnType<typeof setTimeout> | undefined
    const nextDelay = () => {
      if (failures.current > 0) return retryDelay(failures.current)
      return timedOut.current > 0 ? retryDelay(timedOut.current) : VAULT_POLL_MS
    }
    const tick = () => {
      void read().then((outcome) => {
        // An applied answer changes `vault`, which restarts this effect; a
        // failed or superseded read leaves it as it was, so schedule again.
        if (alive && outcome !== 'applied') timer = setTimeout(tick, nextDelay())
      })
    }
    timer = setTimeout(tick, failures.current > 0 || vault !== null ? nextDelay() : 0)
    return () => {
      alive = false
      clearTimeout(timer)
    }
  }, [vault, readFailed, read])

  useEffect(() => {
    const refresh = () => {
      void read()
    }
    window.addEventListener('focus', refresh)
    const stopListening = onVaultRefresh(refresh)
    return () => {
      window.removeEventListener('focus', refresh)
      stopListening()
    }
  }, [read])

  const check = () => {
    setBusy(true)
    vaultCheck()
      .then(adopt, () => setReadFailed(true))
      .finally(() => setBusy(false))
  }

  return { vault, readFailed, busy, adopt, check }
}

export function App({ untrustedContent = DEFAULT_UNTRUSTED_CONTENT }: AppProps) {
  const { vault, readFailed, busy, adopt, check } = useVault()
  return (
    <>
      {/* First on the page and not dismissible: while the vault is blocked
          or unavailable, the vault's features and the handoffs that create,
          apply or resume one are refused by the shell, and this is how the
          user learns why and how to lift it. It is a sibling of every panel
          and never inside one; the agents in the workspaces keep working. */}
      <VaultBanner vault={vault} readFailed={readFailed} busy={busy} onCheck={check} />
      <h1>Omnifrons</h1>
      <UntrustedText content={untrustedContent} />
      <PanelErrorBoundary name="Vault">
        <VaultSection vault={vault} readFailed={readFailed} onPicked={adopt} />
      </PanelErrorBoundary>
      {/* The heavy-asset provider's setup (issue #269): device-level, like
          the vault, and independent of any workspace. */}
      <PanelErrorBoundary name="Proton Drive provider">
        <ProviderSection />
      </PanelErrorBoundary>
      {/* The memory observation (RSP-001 Profile A): device-level and
          independent of any workspace; it only reads. */}
      <PanelErrorBoundary name="Memory">
        <MemorySection />
      </PanelErrorBoundary>
      {/* Each panel gets its own boundary, so a render-time throw in one
          costs that one panel and not the page. These three are siblings
          under a single root, and React unmounts the whole tree on an
          uncaught render throw: without a boundary here, a bad token in the
          agent panel's tables took the approval surface -- the consent gate
          -- down with it. The boundary is per panel rather than one around
          all three for exactly that reason; a shared one would keep the
          page alive and still lose all three surfaces at once. */}
      {/* The name each boundary carries is the name its panel carries on
          the page -- `Demo harness`, `Executable approval`, `Agent` -- and
          not a shorthand for it: the fallback's whole job is to tell the
          user which surface is gone, and it cannot do that with a name the
          page never showed them (R3-040). */}
      <PanelErrorBoundary name="Demo harness">
        <HarnessPanel />
      </PanelErrorBoundary>
      {/* A sibling of HarnessPanel, never a child -- RCS-001-R6 and
          docs/renderer-content-security.md's guarantee that no rendered
          content appears inside an approval surface. The boundary wraps the
          panel and is itself a sibling, so nothing about that containment
          changes. */}
      <PanelErrorBoundary name="Executable approval">
        <ApprovalSurface />
      </PanelErrorBoundary>
      {/* A sibling of HarnessPanel and ApprovalSurface, never nested inside
          either -- spike slice 3's own adapter launch surface keeps the
          same containment guarantee (`docs/spike-log.md` § Slice 3
          renderer). */}
      <PanelErrorBoundary name="Agent">
        <AgentPanel />
      </PanelErrorBoundary>
    </>
  )
}

export default App
