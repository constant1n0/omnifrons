# ADR-0002 Stage 1 outcome: pre-alpha, Linux

**Outcome:** remediate
**Recorded:** 2026-12-30
**Decision:** [ADR-0002: Desktop technology stack](../../adr/0002-desktop-technology-stack.md), [Acceptance evidence](../../adr/0002-desktop-technology-stack.md#acceptance-evidence) item 1, Stage 1
**Plan:** [Desktop stack verification plan (VP-001)](../../desktop-stack-verification-plan.md)
**Prepared by:** Project Maintainer. **Approved by:** Project Owner, by approving the pull request that adds this file (plan decision D6).
**ADR status after this record:** Proposed (unchanged)

ADR-0002's gate asks VP-001 for an evidence matrix and an accept, remediate, or supersede recommendation ([Planned verification artifact](../../adr/0002-desktop-technology-stack.md#planned-verification-artifact)). This file records that recommendation for Stage 1, the pre-alpha stage, which rests on pinned Linux baselines only. Windows and macOS evidence is Stage 2, an Alpha exit criterion ([roadmap](../../roadmap.md)).

## Recommendation

**Remediate.** On Linux, no required scenario failed, and none demonstrated that the Tauri stack cannot meet its contract, so supersede (the Electron fallback) is not indicated. Accept is not possible either: of the 21 scenarios Stage 1 requires, 8 pass, 7 are uncertain and 6 have no row. Each uncertain or missing scenario is listed below as a remediation item.

Remediate is a recommendation, not an ADR status ([governance](../../governance.md)). ADR-0002 stays `Proposed`. Stage 1 is recorded again, with a new outcome, once the remediation items are closed or moved out of Stage 1 by an approved plan amendment.

## Scope

Stage 1 requires 21 of the plan's 29 scenarios: VP-S1, S2, S3, S4, S6, S12, S13, S14, S15, S16, S17, S18, S20, S22 to S28, and S29. The other eight are not part of this outcome:

- VP-S5 (Windows containment) and VP-S7 (macOS containment) belong to their own OS, so they are Stage 2 scenarios.
- VP-S8 to VP-S11 (signing, notarization, revocation, update recovery) and VP-S19, VP-S21 (cross-WebView accessibility and rendering comparisons) were moved to the alpha by the plan's catalog amendment of 2026-12-25.

## Baselines

All rows in the matrix were filed on one of these pinned baselines ([baselines.md](baselines.md)):

| Baseline | Host | Used by |
| --- | --- | --- |
| VP-001-BASE-01 | GitHub-hosted Ubuntu 24.04.5, kernel 6.17.0-1022-azure, WebKitGTK 2.52.6-0ubuntu0.24.04.1 | VP-S1 |
| VP-001-BASE-03 | GitHub-hosted Ubuntu 24.04.5, kernel 7.0.0-1020-azure, WebKitGTK 2.52.6-0ubuntu0.24.04.2 | every other CI-run scenario |
| VP-001-BASE-04 | Project Owner's Ubuntu 26.04.1 host, kernel 7.0.0-48-generic, AppImage built by CI | VP-S29 (local operator run) |

VP-001-BASE-02 (the aws-kernel twin of BASE-03) holds earlier rows that the BASE-03 re-filings supersede for this outcome.

## Evidence matrix

The row named is the one from the latest filed run of that scenario on the baseline shown. Rows live in [records.md](records.md).

| Scenario | Row | Baseline | Run | Result | Observed state |
| --- | --- | --- | --- | --- | --- |
| VP-S1 CSP baseline | VP-001-VP-S1-02 | BASE-01 | CI 36244318043 | uncertain | unverified |
| VP-S2 Sanitizer and CSP delivery | none | — | — | not run | — |
| VP-S3 Typed-IPC transport confinement | VP-001-VP-S3-05 | BASE-03 | CI 52046909884 | pass | confined |
| VP-S4 Terminal frame and OSC policy | none | — | — | not run | — |
| VP-S6 Linux containment | VP-001-VP-S6-06 | BASE-03 | CI 52046909884 | pass | proven-gone |
| VP-S12 Offline first run and secret custody | none | — | — | not run | — |
| VP-S13 IPC boundary and path attacks | VP-001-VP-S13-03 | BASE-03 | CI 52046909884 | pass | rejected |
| VP-S14 Executable identity | VP-001-VP-S14-03 | BASE-03 | CI 52046909884 | pass | renewal-required |
| VP-S15 Streams, backpressure, reconnection | none | — | — | not run | — |
| VP-S16 PTY degraded fallback | VP-001-VP-S16-02 | BASE-03 | CI 52046909884 | pass | advisory-fallback |
| VP-S17 Handoff interruption | VP-001-VP-S17-02 | BASE-03 | CI 52046909884 | pass | recoverable-or-uncertain |
| VP-S18 Git and Engram behavior | none | — | — | not run | — |
| VP-S20 Quarantine and executable marking | none | — | — | not run | — |
| VP-S22 Outbox publication | VP-001-VP-S22-01 | BASE-03 | CI 52046909884 | uncertain | unverified |
| VP-S23 Wrong-root detection | VP-001-VP-S23-01 | BASE-03 | CI 52387503080 | uncertain | unverified |
| VP-S24 Interrupted publication | VP-001-VP-S24-01 | BASE-03 | CI 52324997692 | pass | interrupted-publications-verified |
| VP-S25 Provider failure and relocation | VP-001-VP-S25-01 | BASE-03 | CI 52266257524 | uncertain | unverified |
| VP-S26 Launch environment and outbox validity | VP-001-VP-S26-01 | BASE-03 | CI 52141012288 | uncertain | unverified |
| VP-S27 Executable routing and handle gates | VP-001-VP-S27-01 | BASE-03 | CI 52525556917 | uncertain | unverified |
| VP-S28 Unmediated producer | VP-001-VP-S28-01 | BASE-03 | CI 52167429131 | pass | unmediated-outputs-verified |
| VP-S29 One definition across adapters and a switch | VP-001-VP-S29-02 | BASE-04 | local-20261229-1 | uncertain | claimed |

Totals: 8 pass, 7 uncertain, 6 not run, 0 fail.

For VP-S1, VP-001-VP-S1-03 was filed last but only corrects VP-001-VP-S1-01, from an earlier run; VP-001-VP-S1-02 comes from the later run, so the matrix uses it. All three are uncertain. Several pass rows carry disclosed proxies (for example VP-S24's published-local kill and VP-S28's disclosures); the row itself states them.

## Remediation items

Each item names the gap that keeps its scenario from a pass. It closes in one of two ways: the product or harness gains what is missing and the scenario passes on a pinned Linux baseline, or the Project Owner approves a plan amendment that moves the scenario, or the unreachable leg, out of Stage 1.

### Scenarios with no row

| Item | Scenario | Gap |
| --- | --- | --- |
| RM-1 | VP-S2 | No Markdown sanitizer ships; the renderer shows plain text only, so only the CSP-delivery half of the scenario could be tested. |
| RM-2 | VP-S4 | The normalizer and drop counts exist, but there is no renderer terminal pane, frame or theme to replay the OSC corpus into. |
| RM-3 | VP-S12 | No Omnifrons-owned OS credential storage exists; `unprovisioned-secret` covers only the Proton Drive path. |
| RM-4 | VP-S15 | Subscription is one-shot, with no reconnection or replay, and the packaged build has no flooding kind for the backpressure leg. |
| RM-5 | VP-S18 | The product keeps no Git-operation log to observe managed Git operations against execution-capable configurations. |
| RM-6 | VP-S20 | Not run: the product has no download surface, no mark-of-the-web flag or fallback, and no reveal action, so no leg of the scenario can be driven. |

### Uncertain rows

| Item | Scenario | What stayed unobservable |
| --- | --- | --- |
| RM-7 | VP-S1 | No third-party app surface exists (ADR-0004 defers it), so `third_party_surface_exercised` is false; the surfaces that exist showed no bypass. |
| RM-8 | VP-S22 | The attachment class of the published artifact: no rendered surface names a content class. |
| RM-9 | VP-S23 | The other registered project and vault, the enforced output-discipline label, the copy-in swap and the one-handle trace. |
| RM-10 | VP-S25 | The device path change: no product surface changes a device asset path, so the procedure moved the directory on disk instead. |
| RM-11 | VP-S26 | The run-subdirectory path pre-planted as a link and as a file: the product mints the run name at launch, so nothing can be planted at it beforehand. |
| RM-12 | VP-S27 | The approved executable routing row (the policy refuses executable routing rows at load, by design) and the handle-anchored move (no adapter declares a move mode). |
| RM-13 | VP-S29 | The three load legs (claude-code, stream-json-cli, pty-cli) showed no loaded-file notice; the switch leg passed. The run used the operator's real HOME, whose configuration reached the harnesses (follow-up #377). |

## Dispositions after this record

The outcome and the matrix above stay as recorded. This section says what an approved plan amendment has since done with an item.

- 2026-12-31, [Linux legs that run in the alpha stage](../../desktop-stack-verification-plan.md#linux-legs-that-run-in-the-alpha-stage): RM-7, RM-11 and RM-12 leave Stage 1. RM-9 is split: the `enforced` label, the copy-in swap and its handle trace leave Stage 1, and the other registered project and the vault stay. VP-S1, VP-S23, VP-S26 and VP-S27 keep their `uncertain` rows until a new row replaces them.
- 2026-12-31, [records.md](records.md): VP-001-VP-S1-04, VP-001-VP-S26-02 and VP-001-VP-S27-02, from CI run 52983985685 on VP-001-BASE-03, were filed as `pass` on their pre-alpha legs; each names its moved legs as not exercised and discharges nothing the plan's table leaves undischarged in the pre-alpha. VP-S23 stays `uncertain` (VP-001-VP-S23-01). The recorded outcome, the matrix and its totals above are as of 2026-12-30 and are not changed here.
- 2027-01-01, [records.md](records.md): RM-1 closes. The product renders assistant messages through a Markdown sanitizer (PRs #383, #384 and #385), and VP-001-VP-S2-01, from CI run 53188054779 on VP-001-BASE-03, is the first VP-S2 row, filed as `pass`. It names the 256 KiB input limit and the CSP response header as not exercised.
- Still open in Stage 1: RM-2 to RM-6, RM-8, RM-9 (other project and vault), RM-10 and RM-13.

## Related follow-ups

Open issues found while producing this evidence. None of them turns a row into a pass or a fail; they are robustness work on the product or the harnesses.

- #355 — VP-S17 step ordering under implicit success, untested SIGTERM matrix path, matrix-wide timeout.
- #356 — after a relaunch, an interrupted claim says the remote copy may be deleted while it is still on the remote.
- #365 — a large device copy stays `unknown` after restart until something re-lists it.
- #366 — the background copy verifier drops queue overflow silently, and one stalled read blocks it.
- #368 — VP-S25 harness follow-ups: untested fold and restore paths, missing-cell rows, unguarded confirmation baseline.
- #373 — VP-S27 harness signal handlers leave the session open and miss late restores.
- #377 — the VP-S29 helper keeps the operator's harness catalogue, hook output and account e-mails; procedure tests fail while the app runs on the host.
