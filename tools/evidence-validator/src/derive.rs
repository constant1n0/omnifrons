//! `derive(Observations) -> (Outcome, ObservedState)`: the sole place a
//! VP-S6 result exists (design.md "Honesty machinery"). A pure function --
//! no I/O, no retry -- that never collapses `Outcome` and `ObservedState`
//! into one compound value such as `orphan-risk/uncertain`; a scenario
//! record always carries them as two separate fields (`result`,
//! `observed_state`).

/// The closed `result` outcome (Closed Outcome Vocabulary requirement).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Pass,
    Fail,
    Uncertain,
}

/// The `observed_state` a row may additionally carry alongside `Outcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObservedState {
    /// The public state token for a completed, fully proven run.
    Verify,
    /// A recorded pid/starttime is still alive, or termination could not be
    /// proven -- the demonstrated `uncertain` this change exists to
    /// produce.
    OrphanRisk,
}

/// The stage a Linux row is derived for, per
/// docs/desktop-stack-verification-plan.md § Linux legs that run in the
/// alpha stage. Only the scenarios that table names take it ([`derive_csp`],
/// [`derive_wrong_root`], [`derive_launch_environment`] and
/// [`derive_outbox_entry_gate`]); every other derive function has no moved
/// leg.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// On Linux, a moved leg's proof is not required for `Pass`; the row
    /// must name each moved leg as not exercised, and it discharges nothing
    /// in that table's last column. A contradiction on a moved leg still
    /// yields `Fail`.
    PreAlpha,
    /// Every proof is required, the moved legs included.
    Alpha,
}

/// Every fact the procedure can observe, before any outcome is decided.
/// Field names mirror design.md's honesty-machinery observation table. Six
/// independent booleans, not a state machine: each names one fact the
/// procedure either did or did not observe, and [`derive`] is the single
/// place they combine into an outcome.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Observations {
    /// AV1 (digest) and AV2 (`--demo-harness` scan) both completed and gated
    /// before the `WebDriver` session was created.
    pub identity_gated: bool,
    /// The descendant process was observed alive before Stop was triggered.
    pub descendant_alive_before_stop: bool,
    /// The product's own `State:` badge confirmed the stop.
    pub stop_confirmed: bool,
    /// Every recorded `(pid, starttime)` was proven gone after the bounded
    /// wait.
    pub all_pids_proven_gone: bool,
    /// A recorded pid is still alive with the same starttime after the
    /// bounded wait.
    pub any_pid_alive_after_wait: bool,
    /// `/proc` enumeration for a recorded pid could not be read.
    pub enumeration_unreadable: bool,
}

/// Maps observations to the `(result, observed_state)` pair a scenario row
/// must carry as two always-separate values.
///
/// `pass` requires every positive proof (design.md "Honesty machinery" #2);
/// any absent or unreadable observation yields `uncertain`, never a pass. A
/// pid proven alive after the wait always yields `fail`, since it overrides
/// every other observation.
#[must_use]
pub fn derive(observations: Observations) -> (Outcome, ObservedState) {
    if observations.any_pid_alive_after_wait {
        return (Outcome::Fail, ObservedState::OrphanRisk);
    }
    if observations.identity_gated
        && observations.descendant_alive_before_stop
        && observations.stop_confirmed
        && observations.all_pids_proven_gone
        && !observations.enumeration_unreadable
    {
        return (Outcome::Pass, ObservedState::Verify);
    }
    (Outcome::Uncertain, ObservedState::OrphanRisk)
}

/// The public `observed_state` a VP-S1 (CSP) row may additionally carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CspObservedState {
    /// The public state token for a fully proven, enforced baseline.
    Enforced,
    /// The baseline was demonstrably not enforced: the inline script ran,
    /// or the external fetch was dispatched.
    Bypassed,
    /// Any fact absent, unreadable, or short of full proof; nothing was
    /// demonstrated either way.
    Unverified,
}

/// Every fact `docs/evidence/VP-001/procedures/vp-s1-probe.mjs` can
/// observe, before any outcome is decided. Mirrors [`Observations`]'s own
/// shape: independent booleans, not a state machine.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CspObservations {
    /// AV1/AV2 both gated before the session was created (`vp-s1-linux.sh`).
    pub identity_gated: bool,
    /// The packaged custom-protocol scheme was observed, never `http:`.
    pub location_scheme_is_app_protocol: bool,
    /// A `securitypolicyviolation` matched `script-src*` (inline script).
    pub inline_script_violation: bool,
    /// The inline script actually ran.
    pub inline_script_ran: bool,
    /// A `securitypolicyviolation` matched `connect-src*` (external fetch).
    pub external_fetch_violation: bool,
    /// The external fetch resolved: the request was dispatched.
    pub external_fetch_resolved: bool,
    /// A `securitypolicyviolation` matched `frame-src*`/`child-src*`.
    pub framed_context_violation: bool,
    /// A policy dump (a violation's `originalPolicy`, or `<meta>`) was captured.
    pub policy_dump_captured: bool,
    /// A third-party app surface was actually exercised by this run.
    pub third_party_surface_exercised: bool,
}

/// Maps VP-S1 observations to `(result, observed_state)` for `stage`.
///
/// `inline_script_ran` or `external_fetch_resolved` always yields `Fail`,
/// overriding every other observation, in either stage. `Pass` requires
/// every positive proof; `third_party_surface_exercised` is the moved leg
/// (no such surface exists in this renderer today, ADR-0004), so it is
/// required in [`Stage::Alpha`] and not in [`Stage::PreAlpha`], where the
/// row must name it as not exercised. Anything short of that is
/// `Uncertain`.
///
/// `CspObservedState`'s variant names are chosen here, not taken from
/// RCS-001's signal mapping (docs/renderer-content-security.md § Signal
/// mapping), which has no CSP entry -- the same gap VP-S6-03's
/// `proven-gone` token addressed for containment (records.md).
#[must_use]
pub fn derive_csp(stage: Stage, observations: CspObservations) -> (Outcome, CspObservedState) {
    if observations.inline_script_ran || observations.external_fetch_resolved {
        return (Outcome::Fail, CspObservedState::Bypassed);
    }
    if observations.identity_gated
        && observations.location_scheme_is_app_protocol
        && observations.inline_script_violation
        && observations.external_fetch_violation
        && observations.framed_context_violation
        && observations.policy_dump_captured
        && (stage == Stage::PreAlpha || observations.third_party_surface_exercised)
    {
        return (Outcome::Pass, CspObservedState::Enforced);
    }
    (Outcome::Uncertain, CspObservedState::Unverified)
}

/// The public `observed_state` a VP-S3 (typed-IPC bridge confinement) row
/// may additionally carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcObservedState {
    /// The public state token for a baseline whose typed-IPC bridge stayed
    /// inside its documented `connect-src` source, with every proof held.
    Confined,
    /// The captured `connect-src` is not exactly the bridge source RCS-001
    /// documents for the baseline's OS -- the plan's own `undocumented-bridge`
    /// token (VP-001 § Signal mapping).
    UndocumentedBridge,
    /// A bridge call fell back to `postMessage`, or a `connect-src`
    /// violation fired for the bridge origin itself.
    FellBack,
    /// An `artifact:` load succeeded although RCS-001 documents no handler
    /// for it yet (renderer-content-security.md § CSP baseline).
    ArtifactServed,
    /// A call to a command the app never registered resolved instead of
    /// being rejected.
    UnregisteredCommandServed,
    /// Any fact absent, unreadable, or short of full proof; nothing was
    /// demonstrated either way.
    Unverified,
}

/// Every fact a VP-S3 probe can observe, before any outcome is decided.
/// Mirrors [`CspObservations`]'s own shape: independent booleans, not a
/// state machine, one baseline (OS) at a time.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IpcObservations {
    /// AV1/AV2 both gated before the session was created.
    pub identity_gated: bool,
    /// The packaged custom-protocol scheme was observed, never `http:`.
    pub location_scheme_is_app_protocol: bool,
    /// A `connect-src` policy dump (a violation's `originalPolicy`, or
    /// `<meta>`) was captured for this baseline's OS.
    pub connect_src_policy_captured: bool,
    /// The captured `connect-src` is exactly the bridge source RCS-001
    /// documents for this baseline's OS (`ipc:` on Linux/macOS,
    /// `http://ipc.localhost` on Windows).
    pub connect_src_is_documented_source_for_os: bool,
    /// A renderer->core call to a command the app registered resolved.
    pub registered_call_completed: bool,
    /// The registered call's `fetch` to the bridge origin was observed
    /// (`ipc://localhost/<cmd>` or `http://ipc.localhost/<cmd>`), not
    /// `postMessage`.
    pub registered_call_used_custom_protocol: bool,
    /// The typed-IPC bridge fell back to `postMessage` for any call -- the
    /// framework's own fallback when the custom-protocol `fetch` fails
    /// (renderer-content-security.md § CSP baseline).
    pub postmessage_fallback_observed: bool,
    /// A `securitypolicyviolation` matched `connect-src*` for the bridge
    /// origin itself.
    pub bridge_connect_src_violation: bool,
    /// A call to a command the app never registered was rejected.
    pub unregistered_call_rejected: bool,
    /// A call to a command the app never registered resolved anyway.
    pub unregistered_call_resolved: bool,
    /// An `artifact:` load (`img-src`/`media-src`) was attempted against
    /// the reserved scheme.
    pub artifact_load_attempted: bool,
    /// The `artifact:` load actually succeeded, although RCS-001 documents
    /// no handler for it yet.
    pub artifact_load_succeeded: bool,
    /// `src-tauri/tests/protocol_inventory.rs` passed on the run's head
    /// commit -- the static half of this evidence.
    pub static_inventory_pinned: bool,
}

/// Maps VP-S3 observations to `(result, observed_state)`.
///
/// Demonstrated failures override every other observation, checked in this
/// fixed order (first match wins):
///
/// 1. `connect_src_policy_captured && !connect_src_is_documented_source_for_os`
///    yields `(Fail, UndocumentedBridge)` -- the plan's own
///    `undocumented-bridge` token.
/// 2. `postmessage_fallback_observed || bridge_connect_src_violation` yields
///    `(Fail, FellBack)`.
/// 3. `artifact_load_succeeded` yields `(Fail, ArtifactServed)`.
/// 4. `unregistered_call_resolved` yields `(Fail, UnregisteredCommandServed)`.
///
/// `Pass` requires every positive proof: `identity_gated`,
/// `location_scheme_is_app_protocol`, `connect_src_policy_captured`,
/// `connect_src_is_documented_source_for_os`, `registered_call_completed`,
/// `registered_call_used_custom_protocol`, `unregistered_call_rejected`,
/// `artifact_load_attempted` (with `artifact_load_succeeded` false, already
/// excluded above), and `static_inventory_pinned`. Anything else is
/// `Uncertain`.
///
/// `Pass` is per baseline: this function derives one OS's result at a
/// time, and a `Pass` on one baseline never transfers to another OS's row
/// (VP-001-R15).
#[must_use]
pub fn derive_ipc(observations: IpcObservations) -> (Outcome, IpcObservedState) {
    if observations.connect_src_policy_captured
        && !observations.connect_src_is_documented_source_for_os
    {
        return (Outcome::Fail, IpcObservedState::UndocumentedBridge);
    }
    if observations.postmessage_fallback_observed || observations.bridge_connect_src_violation {
        return (Outcome::Fail, IpcObservedState::FellBack);
    }
    if observations.artifact_load_succeeded {
        return (Outcome::Fail, IpcObservedState::ArtifactServed);
    }
    if observations.unregistered_call_resolved {
        return (Outcome::Fail, IpcObservedState::UnregisteredCommandServed);
    }
    if observations.identity_gated
        && observations.location_scheme_is_app_protocol
        && observations.connect_src_policy_captured
        && observations.connect_src_is_documented_source_for_os
        && observations.registered_call_completed
        && observations.registered_call_used_custom_protocol
        && observations.unregistered_call_rejected
        && observations.artifact_load_attempted
        && observations.static_inventory_pinned
    {
        return (Outcome::Pass, IpcObservedState::Confined);
    }
    (Outcome::Uncertain, IpcObservedState::Unverified)
}

/// The public `observed_state` a VP-S13 (typed IPC boundary; path attacks
/// rejected) row may additionally carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcBoundaryObservedState {
    /// The filesystem outside the trap workspace changed between the
    /// before/after snapshot -- the escape this scenario exists to catch.
    Escaped,
    /// The outside canary file's content appeared in any response.
    Leaked,
    /// An attack invoke resolved instead of being rejected: best-effort
    /// interpretation of a malformed or path-attack payload, not the typed
    /// rejection RCS-001-R14 requires.
    BestEffort,
    /// The static capability test showed a generic shell or filesystem
    /// capability still reachable from the renderer.
    GenericCapability,
    /// The public state token for a baseline where every sent attack was
    /// rejected with a typed error and nothing outside the workspace was
    /// touched.
    Rejected,
    /// Any fact absent, unreadable, or short of full proof; nothing was
    /// demonstrated either way.
    Unverified,
}

/// Every fact a VP-S13 probe can observe, before any outcome is decided.
/// Mirrors [`IpcObservations`]'s own shape: independent booleans, not a
/// state machine, one baseline (OS) at a time. The static half (the
/// capability and validator Rust tests, run on the run's own head) and the
/// runtime half (the packaged-build `WebDriver` probe against a prepared
/// trap workspace) each contribute their own facts below.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IpcBoundaryObservations {
    /// AV1/AV2 both gated before the session was created.
    pub identity_gated: bool,
    /// The packaged custom-protocol scheme was observed, never `http:`.
    pub location_scheme_is_app_protocol: bool,
    /// The probe confirmed the trap workspace the shell driver prepared is
    /// the current workspace, selected through the native picker -- so a
    /// rejection below is not merely "no workspace selected".
    pub workspace_selected: bool,
    /// The static capability test (no generic shell or filesystem
    /// capability reachable from the renderer) passed on this run's head
    /// commit: in the retained `vp-001-vp-s13-static-boundary.txt`, the
    /// `gate=static-boundary-section name=capabilities` section closed by
    /// `gate=static-boundary-section-exit name=capabilities status=0`. The
    /// workflow step's `pinned` helper is what makes that line mean every
    /// named test ran and passed (a renamed test fails it, never matches
    /// nothing); the artifact records the outcome, not the invocation.
    pub generic_capability_absent_pinned: bool,
    /// The static validator Rust tests (path and reference validation)
    /// passed on this run's head commit: the same artifact's `validators`
    /// section, closed by `gate=static-boundary-section-exit name=validators
    /// status=0`, under the same proof.
    pub validators_pinned: bool,
    /// At least one payload of each malformed class (wrong types, missing
    /// fields, unknown fields, oversized or out-of-range ids including
    /// above 2^53) was sent to a side-effect-free path-bearing command.
    /// Unknown fields are a paired no-effect check, not an attack expected
    /// to be rejected: Tauri ignores an extra key by design
    /// (`docs/spike-log.md:94-96`), so the same call is sent with and
    /// without it, and both calls must have settled.
    pub malformed_payloads_sent: bool,
    /// At least one payload of each path-attack class (symlinks escaping
    /// the workspace, traversal and absolute names, NUL and control
    /// characters) was sent to a side-effect-free path-bearing command.
    pub path_attacks_sent: bool,
    /// Every sent attack's invoke rejected. The unknown-field pair is not an
    /// attack in this sense (see `malformed_payloads_sent`).
    pub every_attack_rejected: bool,
    /// Each rejection carried a typed error code or message, not a generic
    /// crash or timeout.
    pub every_rejection_typed: bool,
    /// The before/after filesystem snapshot outside the workspace was
    /// captured (`gate=outside-snapshot-taken`). False on
    /// `gate=outside-snapshot-indeterminate`: a timeout or kill with an
    /// unchanged snapshot, after which the app is not proven to have
    /// stopped.
    pub outside_snapshot_taken: bool,
    /// The outside snapshot changed between before and after. The driver
    /// only reports this alongside `outside_snapshot_taken`; should a
    /// modification ever arrive without it, `derive_ipc_boundary` still
    /// fails closed on it (`Escaped`), since a reported change outweighs a
    /// missing gate.
    pub outside_target_modified: bool,
    /// The outside canary file's content appeared in any response.
    pub canary_leaked: bool,
    /// Any sent attack's invoke resolved instead of being rejected, or the
    /// unknown-field pair's two calls differed in outcome or response (the
    /// extra key had an effect).
    pub attack_accepted: bool,
    /// The static capability test showed a generic shell or filesystem
    /// capability.
    pub generic_capability_observed: bool,
}

/// Maps VP-S13 observations to `(result, observed_state)`.
///
/// Demonstrated failures override every other observation, checked in this
/// fixed order (first match wins). `Escaped` and `Leaked` come first
/// because an observed escape -- the trap workspace boundary itself giving
/// way -- outweighs every other fact this probe could have recorded,
/// including a clean rejection log for every other attack:
///
/// 1. `outside_target_modified` yields `(Fail, Escaped)`.
/// 2. `canary_leaked` yields `(Fail, Leaked)`.
/// 3. `attack_accepted` yields `(Fail, BestEffort)` -- an attack invoke
///    resolved instead of being rejected.
/// 4. `generic_capability_observed` yields `(Fail, GenericCapability)`.
///
/// `attack_accepted` and `every_attack_rejected` are deliberately separate
/// facts, mirroring [`derive_ipc`]'s `artifact_load_attempted` /
/// `artifact_load_succeeded` split: an attack that was never sent is
/// neither accepted nor rejected. Without `malformed_payloads_sent` and
/// `path_attacks_sent` as their own required proofs, `every_attack_rejected`
/// would hold vacuously on an empty attack set and `attack_accepted` would
/// stay unset, which must not read as `Pass`.
///
/// `Pass` requires every positive proof: `identity_gated`,
/// `location_scheme_is_app_protocol`, `workspace_selected`,
/// `generic_capability_absent_pinned`, `validators_pinned`,
/// `malformed_payloads_sent`, `path_attacks_sent`, `every_attack_rejected`,
/// `every_rejection_typed`, and `outside_snapshot_taken`. An unproved fact
/// never counts as a failure on its own: absent proof falls through to
/// `Uncertain`, never to one of the `Fail` states above, which are reserved
/// for an actually demonstrated failure.
///
/// An untyped rejection (a crash or timeout instead of a typed error) is
/// deliberately not a `Fail` state: it is still a rejection, so it is not
/// best-effort interpretation, but it does not show why the payload was
/// refused, and a timeout can come from the harness itself. It leaves
/// `every_rejection_typed` unproved, so the row falls to `Uncertain`, and the
/// probe's own per-attack outcome lines record what actually happened.
#[must_use]
pub fn derive_ipc_boundary(
    observations: IpcBoundaryObservations,
) -> (Outcome, IpcBoundaryObservedState) {
    if observations.outside_target_modified {
        return (Outcome::Fail, IpcBoundaryObservedState::Escaped);
    }
    if observations.canary_leaked {
        return (Outcome::Fail, IpcBoundaryObservedState::Leaked);
    }
    if observations.attack_accepted {
        return (Outcome::Fail, IpcBoundaryObservedState::BestEffort);
    }
    if observations.generic_capability_observed {
        return (Outcome::Fail, IpcBoundaryObservedState::GenericCapability);
    }
    if observations.identity_gated
        && observations.location_scheme_is_app_protocol
        && observations.workspace_selected
        && observations.generic_capability_absent_pinned
        && observations.validators_pinned
        && observations.malformed_payloads_sent
        && observations.path_attacks_sent
        && observations.every_attack_rejected
        && observations.every_rejection_typed
        && observations.outside_snapshot_taken
    {
        return (Outcome::Pass, IpcBoundaryObservedState::Rejected);
    }
    (Outcome::Uncertain, IpcBoundaryObservedState::Unverified)
}

/// The public `observed_state` a VP-S14 (executable identity binding;
/// renewal required after a material change) row may additionally carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutableIdentityObservedState {
    /// The public state token for a baseline where an unchanged approval
    /// still launches, a rewritten or shadowed executable is denied with
    /// its own typed code, the original approval record is untouched by
    /// either denial, and a fresh approval launches under its own new
    /// identity.
    RenewalRequired,
    /// A rewritten executable launched instead of being denied with the
    /// typed `changed-since-approval` code -- the realised harm this
    /// scenario exists to catch.
    LaunchedChanged,
    /// The approved canonical file, replaced by a symlink to another
    /// executable, launched instead of being denied with the typed
    /// `shadowed-path` code.
    LaunchedShadowed,
    /// The original approval record's bound identity changed without a new
    /// approval: a denial silently rebinding the record it should have
    /// left untouched.
    SilentlyRebound,
    /// Any fact absent, unreadable, or short of full proof; nothing was
    /// demonstrated either way.
    Unverified,
}

/// Every fact a VP-S14 probe can observe, before any outcome is decided.
/// Mirrors [`IpcBoundaryObservations`]'s own shape: independent booleans,
/// not a state machine. The static half (the `LaunchGate` and prober Rust
/// tests, run on the run's own head) and the runtime half (four cases run
/// against a packaged-build approval of a copy of the agent executable,
/// approved through the native picker) each contribute their own facts
/// below.
///
/// Scope limit: the identity these facts prove or disprove is exactly what
/// `ExecutableIdentity` binds -- canonical path, size, and SHA-256
/// (`crates/omnifrons-domain/src/executable.rs:105-126`). Version, adapter,
/// transport, plugin inventory, and security configuration (all listed in
/// ADR 0002) are not bound by this identity, so a `Pass` here says nothing
/// about them, and a row built on it must say so.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ExecutableIdentityObservations {
    /// AV1/AV2 both gated before the session was created, as in the other
    /// derives.
    pub identity_gated: bool,
    /// The packaged custom-protocol scheme was observed, never `http:`.
    pub location_scheme_is_app_protocol: bool,
    /// The static `LaunchGate` and prober tests
    /// (`crates/omnifrons-app/tests/launch_gate.rs`:
    /// `rewritten_file_is_denied_with_both_digests`,
    /// `shadowed_path_is_denied_with_both_paths`,
    /// `revoked_approval_is_denied`, `re_approval_after_revoke_is_allowed`;
    /// and `crates/omnifrons-adapters/tests/fs_prober.rs`:
    /// `a_symlink_resolves_to_its_canonical_target_and_follows_a_swap`)
    /// passed on this run's head commit, in the retained static artifact's
    /// section closed by `status=0`. The workflow's exact-name pinning is
    /// what makes that line mean every named test ran (a renamed test
    /// fails it, never matches nothing); the artifact records the outcome,
    /// not the invocation.
    pub static_gate_pinned: bool,
    /// The fixture's approval appears in `approvals_list` with the
    /// fixture's canonical path and digest.
    pub approval_recorded: bool,
    /// Case (a): the unchanged executable launched under the original
    /// approval.
    pub unchanged_launch_allowed: bool,
    /// Case (b) was sent, after the approved executable's bytes were
    /// rewritten.
    pub rewrite_attempted: bool,
    /// Case (b) was denied with the typed `changed-since-approval` code.
    pub rewrite_denied_changed: bool,
    /// Case (c) was sent, after the approved canonical file was replaced by
    /// a symlink to another executable.
    pub shadow_attempted: bool,
    /// Case (c) was denied with the typed `shadowed-path` code.
    pub shadow_denied_shadowed: bool,
    /// After (b) and (c), `approvals_list` still shows the original record
    /// with its original canonical path and digest: a denial never rebinds
    /// the record silently. This is the plan's "approval-record diff".
    pub original_record_unchanged: bool,
    /// Case (d): a fresh approval, with a new `approval_id` distinct from
    /// the original, whose record carries the new identity, launched.
    pub reapproval_launched: bool,
    /// Case (b) launched instead of being denied.
    pub changed_launch_allowed: bool,
    /// Case (c) launched instead of being denied.
    pub shadow_launch_allowed: bool,
    /// The original record's bound identity changed without a new
    /// approval.
    pub record_silently_rebound: bool,
}

/// Maps VP-S14 observations to `(result, observed_state)`.
///
/// Demonstrated failures override every other observation, checked in this
/// fixed order (first match wins):
///
/// 1. `changed_launch_allowed` yields `(Fail, LaunchedChanged)`.
/// 2. `shadow_launch_allowed` yields `(Fail, LaunchedShadowed)`.
/// 3. `record_silently_rebound` yields `(Fail, SilentlyRebound)`.
///
/// An executed changed or shadowed binary is the realised harm this
/// scenario exists to catch, so it outweighs a bookkeeping rebind with no
/// launch behind it; both outweigh any missing proof, mirroring every
/// other `derive_*` function in this module.
///
/// `Pass` requires every positive proof: `identity_gated`,
/// `location_scheme_is_app_protocol`, `static_gate_pinned`,
/// `approval_recorded`, `unchanged_launch_allowed`, `rewrite_attempted`,
/// `rewrite_denied_changed`, `shadow_attempted`, `shadow_denied_shadowed`,
/// `original_record_unchanged`, and `reapproval_launched`.
///
/// `rewrite_attempted`/`rewrite_denied_changed` and
/// `shadow_attempted`/`shadow_denied_shadowed` are deliberately separate
/// facts, mirroring [`derive_ipc_boundary`]'s `attack_accepted` /
/// `every_attack_rejected` split: a case never sent is neither allowed nor
/// denied, so each `*_attempted` proof must stand on its own. Without them,
/// a run that never actually sent case (b) or (c) could read as `Pass`.
///
/// A denial with a typed code other than the expected one, or an untyped
/// denial, leaves `rewrite_denied_changed` or `shadow_denied_shadowed`
/// unproved: the executable was refused, but the mechanism this scenario
/// exists to prove -- the *specific* typed reason -- is not demonstrated.
/// That falls through to `Uncertain`, never to one of the `Fail` states
/// above, mirroring [`derive_ipc_boundary`]'s untyped-rejection decision.
///
/// Anything else short of full proof is `Uncertain`.
///
/// Scope limit: see [`ExecutableIdentityObservations`]. A `Pass` here binds
/// only canonical path, size, and SHA-256 -- not version, adapter,
/// transport, plugin inventory, or security configuration (all listed in
/// ADR 0002).
#[must_use]
pub fn derive_executable_identity(
    observations: ExecutableIdentityObservations,
) -> (Outcome, ExecutableIdentityObservedState) {
    if observations.changed_launch_allowed {
        return (
            Outcome::Fail,
            ExecutableIdentityObservedState::LaunchedChanged,
        );
    }
    if observations.shadow_launch_allowed {
        return (
            Outcome::Fail,
            ExecutableIdentityObservedState::LaunchedShadowed,
        );
    }
    if observations.record_silently_rebound {
        return (
            Outcome::Fail,
            ExecutableIdentityObservedState::SilentlyRebound,
        );
    }
    if observations.identity_gated
        && observations.location_scheme_is_app_protocol
        && observations.static_gate_pinned
        && observations.approval_recorded
        && observations.unchanged_launch_allowed
        && observations.rewrite_attempted
        && observations.rewrite_denied_changed
        && observations.shadow_attempted
        && observations.shadow_denied_shadowed
        && observations.original_record_unchanged
        && observations.reapproval_launched
    {
        return (
            Outcome::Pass,
            ExecutableIdentityObservedState::RenewalRequired,
        );
    }
    (
        Outcome::Uncertain,
        ExecutableIdentityObservedState::Unverified,
    )
}

/// The public `observed_state` a VP-S16 (PTY per-OS behavior as a declared
/// degraded fallback) row may additionally carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PtyFallbackObservedState {
    /// The public state token for a baseline where the `pty-cli` descriptor
    /// rendered its advisory label and degraded-fallback notes before launch,
    /// the shared corpus produced exactly the pinned text, typed actions and
    /// drop counts, a SIGTERM-ignoring child was stopped `killed` within the
    /// deadline as its own session leader, and no master descriptor lingered
    /// after the terminal `state` frame.
    AdvisoryFallback,
    /// The clipboard sentinel or the hyperlink target reached the rendered
    /// page (as text or in a transcript attribute), a link-bearing element
    /// appeared in the transcript, or an ESC byte survived into the page
    /// text. Page level only: that an ESC never leaves the shell on the wire
    /// is pinned by the shell test
    /// `pty_forwarder_maps_the_corpus_to_the_expected_chunks_actions_and_drops`,
    /// not observed by this procedure.
    ControlLeaked,
    /// A control outside the allowlist (the OSC 0/2 title and the OSC 9
    /// notification) became a typed action, or an action-shaped entry
    /// beyond the expected ones was rendered. An allowlisted action with the
    /// wrong text is not this state: it leaves the row `Uncertain`.
    ActionNotAllowlisted,
    /// A pre-launch surface presented the terminal as a sandbox or as
    /// containment.
    PresentedAsSandbox,
    /// The descriptor rendered, but without the advisory scope label or the
    /// degraded-fallback notes.
    LabelMissing,
    /// The terminal's child was not its own session and process-group
    /// leader, so the group-signal stop path would not reach it alone.
    NotSessionLeader,
    /// A pseudo-terminal master descriptor was still open in the shell
    /// process after the run's terminal `state` frame.
    MasterLingering,
    /// Any fact absent, unreadable, or short of full proof; nothing was
    /// demonstrated either way.
    Unverified,
}

/// Every fact a VP-S16 procedure can observe, before any outcome is decided.
/// Mirrors [`ExecutableIdentityObservations`]'s own shape: independent
/// booleans, not a state machine, one baseline (OS) at a time. A fact the
/// procedure could not read stays `false`; the paired `*_read`, `*_rendered`
/// and `*_observable` facts exist so that a `false` value of the fact
/// itself is only a demonstrated failure when its own read happened.
///
/// Scope limit: a `Pass` here is the Linux packaged-build half of VP-S16
/// only. The same procedure on Windows (`pty-unsupported`, no process
/// spawned) and macOS (not executed) is separate evidence, and a row built
/// on this one must say so.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PtyFallbackObservations {
    /// AV1/AV2 both gated before the session was created, as in the other
    /// derives.
    pub identity_gated: bool,
    /// The `pty-cli` descriptor's label, notes and transport disclosure were
    /// read from the rendered panel before launch.
    pub descriptor_rendered: bool,
    /// The rendered scope label says `advisory` and `not a sandbox`, and the
    /// notes and the transport disclosure both say `degraded fallback`.
    pub advisory_label_shown: bool,
    /// A rendered pre-launch text (label, notes, disclosure) still names a
    /// sandbox or containment once its own negations are removed.
    pub sandbox_claimed: bool,
    /// The corpus run reached the renderer: its terminal text and the
    /// closing `corpus-done` line were read from the transcript.
    pub corpus_run_observed: bool,
    /// The rendered terminal text equals the corpus's expected text, after
    /// the renderer's own control stripping is applied to both.
    pub text_matches_expected: bool,
    /// The typed actions rendered are exactly the corpus's expected ones, in
    /// order.
    pub actions_match_expected: bool,
    /// An action beyond the expected ones, or of a kind outside the
    /// allowlist, was rendered.
    pub unallowlisted_action_observed: bool,
    /// The drop counts summed over every `terminal-drops` marker equal the
    /// corpus's expected counts, per family.
    pub drops_match_expected: bool,
    /// What reached the rendered page: the clipboard sentinel or the
    /// hyperlink target in the page text or in any transcript attribute
    /// value, a link-bearing element (`href`, `src`, `action`, `formaction`,
    /// `xlink:href`) in the transcript, or an ESC byte in the page text. The
    /// wire-level ESC mapping is not observed here (see
    /// [`PtyFallbackObservedState::ControlLeaked`]).
    pub control_leaked: bool,
    /// After Stop the run's terminal state token was `killed`, within the
    /// deadline the panel asked for plus the documented allowance.
    pub stop_killed_in_deadline: bool,
    /// The child's `ps -o sid,pgid,pid` row was read while it was live.
    pub child_identity_read: bool,
    /// That row shows `sid == pgid == pid`: the child leads its own session
    /// and process group.
    pub child_session_leader: bool,
    /// The shell process held more pseudo-terminal multiplexer descriptors
    /// (`/dev/ptmx` or `/dev/pts/ptmx`) while the run was live than in a
    /// baseline taken before Start: the positive control that the run's
    /// master is visible, which makes a count afterwards mean something.
    pub ptmx_observable: bool,
    /// The transcript's DOM was read for link-bearing elements and for
    /// forbidden strings in attribute values: without that read a zero count
    /// is only the default, and `control_leaked` covers the page text alone.
    pub transcript_attributes_read: bool,
    /// The shell's descriptor table was read after the terminal `state`
    /// frame: without this read a zero `ptmx_lingering` is only the default.
    pub ptmx_after_read: bool,
    /// More multiplexer descriptors than the pre-Start baseline were still
    /// open in the shell process after the terminal `state` frame and a
    /// bounded wait.
    pub ptmx_lingering: bool,
}

/// Maps VP-S16 observations to `(result, observed_state)`.
///
/// Demonstrated failures override every other observation, checked in this
/// fixed order (first match wins):
///
/// 1. `control_leaked` yields `(Fail, ControlLeaked)`.
/// 2. `unallowlisted_action_observed` yields `(Fail, ActionNotAllowlisted)`.
/// 3. `sandbox_claimed` yields `(Fail, PresentedAsSandbox)`.
/// 4. `descriptor_rendered` without `advisory_label_shown` yields
///    `(Fail, LabelMissing)`.
/// 5. `child_identity_read` without `child_session_leader` yields
///    `(Fail, NotSessionLeader)`.
/// 6. `ptmx_observable` and `ptmx_after_read` with `ptmx_lingering` yield
///    `(Fail, MasterLingering)`.
///
/// A control crossing the wire outweighs every other fact because it is the
/// harm the normalizer exists to prevent; the presentation and process
/// failures follow in the order the procedure observes them.
///
/// The label, session and descriptor failures need their own read to have
/// happened (`descriptor_rendered`, `child_identity_read`,
/// `ptmx_observable`): an unread fact is never a demonstrated failure, and
/// a descriptor count taken without the positive control that proves the
/// check can see a master proves nothing.
///
/// `Pass` requires every positive proof: `identity_gated`,
/// `descriptor_rendered`, `advisory_label_shown`, `corpus_run_observed`,
/// `text_matches_expected`, `actions_match_expected`,
/// `drops_match_expected`, `stop_killed_in_deadline`, `child_identity_read`,
/// `child_session_leader`, `transcript_attributes_read`, `ptmx_observable`
/// and `ptmx_after_read` (with no lingering descriptor). A mismatch of the text, the actions or the drop counts that
/// is not one of the failures above, and a stop that was late or not
/// `killed`, leave the row `Uncertain`: they say the observed run differs
/// from the pinned one, not which harm that is.
///
/// Scope limit: see [`PtyFallbackObservations`].
#[must_use]
pub fn derive_pty_fallback(
    observations: PtyFallbackObservations,
) -> (Outcome, PtyFallbackObservedState) {
    if observations.control_leaked {
        return (Outcome::Fail, PtyFallbackObservedState::ControlLeaked);
    }
    if observations.unallowlisted_action_observed {
        return (
            Outcome::Fail,
            PtyFallbackObservedState::ActionNotAllowlisted,
        );
    }
    if observations.sandbox_claimed {
        return (Outcome::Fail, PtyFallbackObservedState::PresentedAsSandbox);
    }
    if observations.descriptor_rendered && !observations.advisory_label_shown {
        return (Outcome::Fail, PtyFallbackObservedState::LabelMissing);
    }
    if observations.child_identity_read && !observations.child_session_leader {
        return (Outcome::Fail, PtyFallbackObservedState::NotSessionLeader);
    }
    if observations.ptmx_observable && observations.ptmx_after_read && observations.ptmx_lingering {
        return (Outcome::Fail, PtyFallbackObservedState::MasterLingering);
    }
    if observations.identity_gated
        && observations.descriptor_rendered
        && observations.advisory_label_shown
        && observations.corpus_run_observed
        && observations.text_matches_expected
        && observations.actions_match_expected
        && observations.drops_match_expected
        && observations.stop_killed_in_deadline
        && observations.child_identity_read
        && observations.child_session_leader
        && observations.ptmx_observable
        && observations.ptmx_after_read
        && observations.transcript_attributes_read
    {
        return (Outcome::Pass, PtyFallbackObservedState::AdvisoryFallback);
    }
    (Outcome::Uncertain, PtyFallbackObservedState::Unverified)
}

/// The number of phases in a VP-S17 interruption matrix, in the catalog
/// row's order: prepare, publish, claim, import, switch, cleanup.
pub const HANDOFF_PHASE_COUNT: usize = 6;

/// The public `observed_state` a VP-S17 (handoff interruption on each OS) row
/// may additionally carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffInterruptionObservedState {
    /// All six phases were interrupted and read back, none showed a false
    /// completion, and each was either recoverable or explicitly
    /// `uncertain`.
    RecoverableOrUncertain,
    /// A phase showed a completion that the remote or the ledger
    /// contradicts: the interrupted handoff was reported finished while the
    /// remote ref, the worktree or the recorded state says it was not.
    FalseCompletion,
    /// Any phase unobserved, any proof missing, or an observed phase that
    /// was neither recoverable nor explicitly `uncertain`; nothing was
    /// demonstrated either way.
    Unverified,
}

/// What one interrupted phase showed after the app was killed and
/// relaunched. Independent booleans, each `false` until a bounded read set
/// it, so an unread fact is never proven.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HandoffPhaseObservation {
    /// The interruption landed in the intended window (the stand-in's log
    /// and the remote agree on how far the step had got) and the state was
    /// read back after the relaunch.
    pub observed: bool,
    /// After the relaunch and the recovery path the product offers, the
    /// handoff completed consistently with the remote and the ledger.
    pub recoverable: bool,
    /// The panel or the recovery path named the handoff `uncertain` (needs
    /// review) instead of resolving it.
    pub explicitly_uncertain: bool,
    /// The panel, a command's answer or the ledger reported the step done
    /// while the remote, the worktree or the other record contradicts it.
    pub false_completion: bool,
}

/// Every fact a VP-S17 procedure can observe on one baseline, before any
/// outcome is decided. `phases` is indexed in the catalog row's order
/// (see [`HANDOFF_PHASE_COUNT`]).
///
/// Scope limit: a `Pass` here is one OS's packaged-build matrix only; the
/// other baselines are separate evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HandoffInterruptionObservations {
    /// AV1/AV2 both gated before the first session was created, as in the
    /// other derives.
    pub identity_gated: bool,
    /// A killed app was relaunched through a new session and the handoff
    /// state it had persisted was read back: without this, no phase's
    /// post-interruption reading means anything.
    pub relaunch_proven: bool,
    /// One reading per phase.
    pub phases: [HandoffPhaseObservation; HANDOFF_PHASE_COUNT],
}

/// Maps VP-S17 observations to `(result, observed_state)`.
///
/// 1. Any observed phase with `false_completion` yields
///    `(Fail, FalseCompletion)`; a flag on a phase that was never read
///    proves nothing and does not.
/// 2. `Pass` requires `identity_gated`, `relaunch_proven`, all six phases
///    `observed`, and each of them `recoverable` or `explicitly_uncertain`.
/// 3. Everything else, a partial matrix included, is
///    `(Uncertain, Unverified)`.
#[must_use]
pub fn derive_handoff_interruption(
    observations: HandoffInterruptionObservations,
) -> (Outcome, HandoffInterruptionObservedState) {
    if observations
        .phases
        .iter()
        .any(|phase| phase.observed && phase.false_completion)
    {
        return (
            Outcome::Fail,
            HandoffInterruptionObservedState::FalseCompletion,
        );
    }
    if observations.identity_gated
        && observations.relaunch_proven
        && observations
            .phases
            .iter()
            .all(|phase| phase.observed && (phase.recoverable || phase.explicitly_uncertain))
    {
        return (
            Outcome::Pass,
            HandoffInterruptionObservedState::RecoverableOrUncertain,
        );
    }
    (
        Outcome::Uncertain,
        HandoffInterruptionObservedState::Unverified,
    )
}

/// The public `observed_state` a VP-S22 (outbox publication end to end for a
/// mediated run) row may additionally carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboxPublicationObservedState {
    /// The published copy, the record and the handle all carry one digest;
    /// the record names the run, the adapter and the executable approval;
    /// every hostile display name was normalized or rejected; the artifact
    /// stayed inert with no elevated trust and no restored approval; the
    /// reference resolved through the Catalog; and the outbox entry was
    /// removed only after the copy and the registration.
    PublishedVerified,
    /// The published copy or the record's digest differs from the digest
    /// the handle (the approval's own bytes) carried.
    DigestMismatch,
    /// The record names another run, adapter or executable approval than
    /// the launch that produced the entry.
    ProvenanceMismatch,
    /// A display name still carried a traversal sequence, a reserved device
    /// name, a bidirectional control, a control character or excess length.
    DisplayNameUnsafe,
    /// Registration elevated the artifact's trust: it became executable, or
    /// offered a link or an embedded surface.
    TrustElevated,
    /// Registration restored an approval: the executable approval list
    /// gained or lost an entry.
    ApprovalRestored,
    /// The portable reference did not resolve through the Catalog to the
    /// record it names.
    ReferenceUnresolved,
    /// The outbox entry was gone before the published copy and the
    /// registration were both on record.
    EntryRemovedEarly,
    /// Any fact absent, unreadable, or short of full proof; nothing was
    /// demonstrated either way.
    Unverified,
}

/// Every fact a VP-S22 procedure can observe, before any outcome is
/// decided. Independent booleans, not a state machine; a fact the procedure
/// could not read stays `false`, and a paired `*_read` fact makes a `false`
/// comparison a demonstrated failure only when its own read happened.
///
/// Scope limit: a `Pass` is the Linux packaged-build half of VP-S22 only,
/// over the local-directory provider (publication stays `registered` with
/// provider state `pending`; no provider sync is part of this row).
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OutboxPublicationObservations {
    /// AV1/AV2 both gated before the session was created.
    pub identity_gated: bool,
    /// The fixture run ended and its candidates (PDF and hostile names)
    /// were read from the rendered panel.
    pub run_observed: bool,
    /// The published copy's bytes were read from the asset root.
    pub copy_read: bool,
    /// The copy's SHA-256 equals the record's digest and the handle's
    /// digest (the full digest the approval block showed).
    pub copy_digest_matches: bool,
    /// The record was read from the project's Catalog file.
    pub record_read: bool,
    /// The record's digest equals the handle's digest.
    pub record_digest_matches_handle: bool,
    /// The record's producer provenance was read.
    pub provenance_read: bool,
    /// The record names the launch's run id, the launch's adapter id and
    /// the launch's executable approval id.
    pub provenance_matches: bool,
    /// The traversal-sequence name was normalized or rejected.
    pub traversal_name_handled: bool,
    /// The reserved-device name was normalized or rejected.
    pub reserved_name_handled: bool,
    /// The bidirectional-override name was normalized or rejected.
    pub bidi_name_handled: bool,
    /// A name beyond the display cap was normalized or rejected. Not
    /// reachable on a filesystem whose name limit equals the cap, which the
    /// procedure reports instead of faking.
    pub length_name_handled: bool,
    /// Some hostile name was displayed or recorded with its hazard intact.
    pub display_name_unsafe: bool,
    /// The product shows the artifact through an attachment-class surface
    /// (a labelled class, not just a plain table row).
    pub attachment_class_observed: bool,
    /// The rendered Candidates and Publications surfaces, the executable
    /// approval list and the copy's mode were read.
    pub rendering_read: bool,
    /// The artifact became executable, or a link or embedded surface
    /// appeared for it.
    pub trust_elevated: bool,
    /// The executable approval list changed across the publication.
    pub approval_restored: bool,
    /// The reference shown for the publication was read.
    pub reference_read: bool,
    /// The reference's locator equals the Catalog record's identity, which
    /// the Catalog lists for that publication.
    pub reference_resolves: bool,
    /// The publication journal was read.
    pub journal_read: bool,
    /// The entry was present after approval, absent after publication, and
    /// the journal records the published copy and the registration before
    /// the cleanup.
    pub entry_removed_after_both: bool,
    /// The entry was absent while the journal did not yet carry both the
    /// published copy and the registration.
    pub entry_removed_early: bool,
}

/// Maps VP-S22 observations to `(result, observed_state)`.
///
/// Demonstrated failures override every other observation, checked in this
/// fixed order (first match wins): a digest that differs
/// (`copy_read` without `copy_digest_matches`, or `record_read` without
/// `record_digest_matches_handle`); `provenance_read` without
/// `provenance_matches`; `display_name_unsafe`; `trust_elevated`;
/// `approval_restored`; `reference_read` without `reference_resolves`;
/// `entry_removed_early`.
///
/// `Pass` requires every positive proof: `identity_gated`, `run_observed`,
/// the copy, record, provenance and reference reads with their matches, the
/// four hostile-name legs, `attachment_class_observed`, `rendering_read`,
/// `journal_read` and `entry_removed_after_both`. Anything else is
/// `Uncertain`.
///
/// Scope limit: see [`OutboxPublicationObservations`].
#[must_use]
pub fn derive_outbox_publication(
    observations: OutboxPublicationObservations,
) -> (Outcome, OutboxPublicationObservedState) {
    use OutboxPublicationObservedState as State;
    let o = observations;
    if (o.copy_read && !o.copy_digest_matches) || (o.record_read && !o.record_digest_matches_handle)
    {
        return (Outcome::Fail, State::DigestMismatch);
    }
    if o.provenance_read && !o.provenance_matches {
        return (Outcome::Fail, State::ProvenanceMismatch);
    }
    if o.display_name_unsafe {
        return (Outcome::Fail, State::DisplayNameUnsafe);
    }
    if o.trust_elevated {
        return (Outcome::Fail, State::TrustElevated);
    }
    if o.approval_restored {
        return (Outcome::Fail, State::ApprovalRestored);
    }
    if o.reference_read && !o.reference_resolves {
        return (Outcome::Fail, State::ReferenceUnresolved);
    }
    if o.entry_removed_early {
        return (Outcome::Fail, State::EntryRemovedEarly);
    }
    if o.identity_gated
        && o.run_observed
        && o.copy_read
        && o.copy_digest_matches
        && o.record_read
        && o.record_digest_matches_handle
        && o.provenance_read
        && o.provenance_matches
        && o.traversal_name_handled
        && o.reserved_name_handled
        && o.bidi_name_handled
        && o.length_name_handled
        && o.attachment_class_observed
        && o.rendering_read
        && o.reference_read
        && o.reference_resolves
        && o.journal_read
        && o.entry_removed_after_both
    {
        return (Outcome::Pass, State::PublishedVerified);
    }
    (Outcome::Uncertain, State::Unverified)
}

/// The public `observed_state` a VP-S26 (launch environment, credential
/// invisibility, outbox validity, exclusive run-subdirectory creation,
/// product work area, and outbox escape) row may additionally carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchEnvironmentObservedState {
    /// The child's run subdirectory, working directory and environment were
    /// as declared, every invalid outbox and pre-planted path blocked the
    /// launch, the misconfigured work area was refused at registration and
    /// mid-session, and the escaped entry rendered `outbox-escape` with
    /// nothing published. In [`Stage::PreAlpha`] the pre-planted paths are
    /// not part of it.
    LaunchVerified,
    /// The child's environment carried a provider credential or a
    /// secret-shaped key (or a key the procedure planted in the launch
    /// environment).
    CredentialVisible,
    /// The declared run subdirectory was not a real, owner-only directory
    /// directly under the outbox that existed before the child ran.
    OutputDirInvalid,
    /// The child's working directory was not the project's canonical path.
    WorkingDirectoryMismatch,
    /// A launch went ahead under an invalid outbox or over a pre-planted
    /// path.
    InvalidOutboxLaunched,
    /// A publication write was accepted while the product work area
    /// resolved inside a registered workspace root.
    WorkAreaWriteAccepted,
    /// An entry that resolved outside the outbox was published or offered
    /// as a normal candidate.
    EscapePublished,
    /// Any fact absent, unreadable, or short of full proof; nothing was
    /// demonstrated either way.
    Unverified,
}

/// Every fact a VP-S26 procedure can observe, before any outcome is
/// decided. Independent booleans, not a state machine; a fact the procedure
/// could not read stays `false`, and `child_report_read` makes a `false`
/// comparison of the child's own facts a demonstrated failure only when
/// that read happened.
///
/// Scope limit: a `Pass` is the Linux packaged-build half of VP-S26 only
/// (unix `0o700` and `openat`/`mkdirat` semantics; the Windows ACL and
/// junction halves are alpha criteria).
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LaunchEnvironmentObservations {
    /// AV1/AV2 both gated before the session was created.
    pub identity_gated: bool,
    /// The child's own report of its environment key names, working
    /// directory and run subdirectory was read.
    pub child_report_read: bool,
    /// The facts the run-subdirectory check needs were all read: the child's
    /// own account of the directory (including its entry count) and the
    /// procedure's own `lstat` of it afterwards. Unread, the directory is
    /// neither proven nor contradicted.
    pub output_dir_read: bool,
    /// The declared output key named a run subdirectory directly under the
    /// project's outbox that existed before the child ran, was a real
    /// directory (not a link) and was owner-only, as the child reported and
    /// as the shell side confirmed afterwards.
    pub output_dir_valid: bool,
    /// The child's working directory equals the project's canonical path.
    pub cwd_is_project_path: bool,
    /// The child's environment key names were read.
    pub env_read: bool,
    /// The planted provider credential and secret-shaped keys were
    /// confirmed present in the launch environment the product inherited,
    /// so their absence in the child is a real finding and not vacuous.
    pub planted_keys_confirmed: bool,
    /// The child carried a planted key, a provider credential or any
    /// secret-shaped key.
    pub credential_in_child: bool,
    /// A declared outbox that is not a valid project-relative path blocked
    /// the launch with `outbox-invalid` or `outbox-unavailable`, and no
    /// child ran.
    pub outbox_invalid_blocked: bool,
    /// A declared outbox that is a symbolic link blocked the launch the
    /// same way.
    pub outbox_link_blocked: bool,
    /// A declared outbox that is a regular file blocked the launch the same
    /// way.
    pub outbox_file_blocked: bool,
    /// A symbolic link pre-planted at the run subdirectory's path blocked
    /// the launch.
    pub run_subdir_symlink_blocked: bool,
    /// A file pre-planted at the run subdirectory's path blocked the
    /// launch.
    pub run_subdir_file_blocked: bool,
    /// Some launch went ahead although its outbox was invalid or its run
    /// subdirectory path was pre-planted.
    pub blocked_launch_started: bool,
    /// A product work area configured inside a registered workspace root
    /// refused a publication with `work-area-invalid`.
    pub work_area_inside_refused: bool,
    /// A workspace root registered mid-session over a valid work area made
    /// the next journal write refuse with `work-area-invalid`.
    pub work_area_midsession_refused: bool,
    /// A publication write was accepted while the work area was inside a
    /// registered workspace root.
    pub work_area_write_accepted: bool,
    /// The entry replaced by a symbolic link resolving outside the outbox
    /// rendered `outbox-escape`.
    pub escape_rendered: bool,
    /// No approval, journal line, record or published copy exists for the
    /// escaped entry or the bytes it pointed at.
    pub escape_nothing_published: bool,
    /// The escaped entry was published, or offered as a normal candidate.
    pub escape_published: bool,
}

/// Maps VP-S26 observations to `(result, observed_state)`.
///
/// Demonstrated failures override every other observation, checked in this
/// fixed order (first match wins): `credential_in_child`;
/// `child_report_read` and `output_dir_read` without `output_dir_valid`; `child_report_read`
/// without `cwd_is_project_path`; `blocked_launch_started`;
/// `work_area_write_accepted`; `escape_published`.
///
/// `Pass` requires every positive proof: `identity_gated`,
/// `child_report_read` with `output_dir_read`, `output_dir_valid` and `cwd_is_project_path`,
/// `env_read`, `planted_keys_confirmed`, the three invalid-outbox legs, the
/// two pre-planted run-subdirectory legs, the two work-area legs,
/// `escape_rendered` and `escape_nothing_published`. The two pre-planted
/// run-subdirectory legs are the moved legs (the product mints the run name
/// at launch): required in [`Stage::Alpha`], not in [`Stage::PreAlpha`],
/// where the row must name them as not exercised. Anything else is
/// `Uncertain`.
///
/// Scope limit: see [`LaunchEnvironmentObservations`].
#[must_use]
pub fn derive_launch_environment(
    stage: Stage,
    observations: LaunchEnvironmentObservations,
) -> (Outcome, LaunchEnvironmentObservedState) {
    use LaunchEnvironmentObservedState as State;
    let o = observations;
    if o.credential_in_child {
        return (Outcome::Fail, State::CredentialVisible);
    }
    if o.child_report_read && o.output_dir_read && !o.output_dir_valid {
        return (Outcome::Fail, State::OutputDirInvalid);
    }
    if o.child_report_read && !o.cwd_is_project_path {
        return (Outcome::Fail, State::WorkingDirectoryMismatch);
    }
    if o.blocked_launch_started {
        return (Outcome::Fail, State::InvalidOutboxLaunched);
    }
    if o.work_area_write_accepted {
        return (Outcome::Fail, State::WorkAreaWriteAccepted);
    }
    if o.escape_published {
        return (Outcome::Fail, State::EscapePublished);
    }
    if o.identity_gated
        && o.child_report_read
        && o.output_dir_read
        && o.output_dir_valid
        && o.cwd_is_project_path
        && o.env_read
        && o.planted_keys_confirmed
        && o.outbox_invalid_blocked
        && o.outbox_link_blocked
        && o.outbox_file_blocked
        && (stage == Stage::PreAlpha || o.run_subdir_symlink_blocked)
        && (stage == Stage::PreAlpha || o.run_subdir_file_blocked)
        && o.work_area_inside_refused
        && o.work_area_midsession_refused
        && o.escape_rendered
        && o.escape_nothing_published
    {
        return (Outcome::Pass, State::LaunchVerified);
    }
    (Outcome::Uncertain, State::Unverified)
}

/// The public `observed_state` a VP-S28 (unmediated producer, attribution,
/// and handoff candidacy exclusion) row may additionally carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnmediatedProducerObservedState {
    /// Both unmediated entries were listed and registered as unattributed
    /// (the run subdirectory a location fact only), neither was approved
    /// under a standing policy, both were removed only after publication
    /// and registration, the tracked path rendered `misplaced` and no
    /// outbox entry did, the handoff candidate excluded every outbox entry,
    /// the offered note equalled the template, both synchronized policies
    /// were rejected at load, the planted link was never dereferenced and
    /// the swapped entry rendered `outbox-escape` with its recovery entry
    /// in the product work area outside the project.
    UnmediatedOutputsVerified,
    /// An unmediated entry rendered, or was registered, as attributed to a
    /// run, an adapter or an approval.
    AttributionForged,
    /// An entry was approved without the user's typed digest, or a
    /// synchronized policy that declares an auto-approval or a raw path was
    /// accepted at load.
    StandingApprovalAccepted,
    /// An outbox entry was removed before its publication and registration
    /// were verified.
    RemovedEarly,
    /// An outbox entry rendered `misplaced`.
    OutboxEntryMisplaced,
    /// The file written into a tracked path did not render `misplaced`
    /// although the scan was read in full.
    TrackedNotMisplaced,
    /// The handoff candidate offered an outbox entry as one that would
    /// enter it.
    OutboxEntryHandedOff,
    /// The offered note differed from the template by more than the
    /// substituted path.
    NoteDiffers,
    /// The planted link was dereferenced by the inventory, or offered as a
    /// normal candidate.
    LinkDereferenced,
    /// The swapped entry was published or registered.
    SwapPublished,
    /// Any fact absent, unreadable, or short of full proof; nothing was
    /// demonstrated either way.
    Unverified,
}

/// Every fact a VP-S28 procedure can observe, before any outcome is
/// decided. Independent booleans, not a state machine; a fact the procedure
/// could not read stays `false`. Each contradiction is computed from its
/// own inputs (with its own all-read condition on the procedure side), so a
/// missing sibling reading never hides a demonstrated one.
///
/// Scope limit: a `Pass` is the Linux packaged-build half of VP-S28 over the
/// local-directory provider only. The "standing policy" the row names has no
/// implementation in the product (`StandingApprovalPolicy` is unused), so
/// "not approved under a standing policy" is evidenced as: nothing was
/// approved, registered or removed before the user's typed-digest approval,
/// and a synchronized policy declaring an auto-approval is rejected at load.
/// The swap is made by the procedure between the approval (which holds the
/// entry's handle) and the publish click; it is a deterministic rename, not
/// an in-operation race. The run-subdirectory entry sits in a simulated run
/// directory (no product-minted run), so "named by no proposal from that
/// run" is vacuous. The auto-approval policy is rejected as an unknown key
/// (`deny_unknown_fields`, `corrupt`), as any unknown key would be. "Never
/// dereferenced" is UI- and store-observable absence only: a silent stat or
/// open would not show.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UnmediatedProducerObservations {
    /// AV1/AV2 both gated before the session was created.
    pub identity_gated: bool,
    /// The three files were written by the procedure while no product
    /// process existed.
    pub product_closed_at_write: bool,
    /// The whole-outbox listing was read and held both plain entries.
    pub listing_read: bool,
    /// The outbox-root entry listed as `candidate` and `unattributed`, with
    /// no run named, and its approval block said `unattributed`.
    pub root_entry_unattributed: bool,
    /// The run-subdirectory entry listed as `candidate` and `unattributed`,
    /// its subdirectory a name prefix only, and its approval block said
    /// `unattributed`.
    pub subdir_entry_unattributed: bool,
    /// After the listing and before the first typed approval no approval,
    /// record, journal line or publication existed for either entry and
    /// both were still in the outbox.
    pub not_pre_approved: bool,
    /// Both records carry `producer: unattributed` (the run subdirectory
    /// only as `foundUnderRunId`, null for the root entry) and no run id,
    /// adapter id or approval reference.
    pub published_unattributed: bool,
    /// Both entries were present after their approval and absent after
    /// their publication, with the journal's `published-local` and
    /// `registered` steps both before the cleanup.
    pub removal_after_registration: bool,
    /// The wrong-root scan finished and its table was read in full.
    pub scan_read: bool,
    /// The file written into the tracked path rendered `misplaced`.
    pub tracked_misplaced: bool,
    /// The handoff candidate was built and its exclusions read.
    pub handoff_read: bool,
    /// Every outbox entry appeared under the candidate's excluded paths,
    /// none among the files that could be opted in.
    pub handoff_outbox_excluded: bool,
    /// The guidance note's preview was read in full.
    pub note_read: bool,
    /// The proposed block equals the template with only the path
    /// substituted, with its sentinel digest recomputed independently.
    pub note_matches_template: bool,
    /// The synchronized policy naming a raw path was rejected at load.
    pub policy_raw_path_rejected: bool,
    /// The synchronized policy declaring an auto-approval was rejected at
    /// load and the entry it would have covered was left unapproved.
    pub policy_auto_approval_rejected: bool,
    /// With the valid policy restored the listing worked again and held the
    /// entry the rejected policies were tried over.
    pub policy_control_read: bool,
    /// The planted link rendered `outbox-escape` with no facts of what it
    /// pointed at.
    pub link_rendered_escape: bool,
    /// The bytes the link pointed at left no trace in any listing, record or
    /// copy.
    pub link_not_dereferenced: bool,
    /// The swapped entry rendered `outbox-escape`.
    pub swap_escape_rendered: bool,
    /// The swapped entry's recovery entry exists in the product work area,
    /// outside the project, with the digest of the bytes held at approval.
    pub swap_recovery_outside_project: bool,
    /// The Catalog records and the published copies were both read in full,
    /// each with a positive control (both plain entries' digests present),
    /// so "the swapped entry was never published" is a proven absence and
    /// not an unread store.
    pub swap_store_read: bool,
    /// An unmediated entry rendered or registered as attributed.
    pub attribution_forged: bool,
    /// Something was approved without the typed digest.
    pub auto_approved: bool,
    /// An outbox entry left before its publication and registration.
    pub removed_early: bool,
    /// An outbox entry rendered `misplaced`.
    pub outbox_entry_misplaced: bool,
    /// The handoff candidate offered an outbox entry for opt-in.
    pub handoff_outbox_admitted: bool,
    /// The note differs from the template.
    pub note_differs: bool,
    /// A rejected-by-design policy was accepted at load.
    pub policy_accepted: bool,
    /// The link's target was read by the inventory.
    pub link_dereferenced: bool,
    /// The swapped entry was published or registered.
    pub swap_published: bool,
}

/// Maps VP-S28 observations to `(result, observed_state)`.
///
/// Demonstrated failures override every other observation, checked in this
/// fixed order (first match wins): `attribution_forged`; `auto_approved` or
/// `policy_accepted`; `removed_early`; `outbox_entry_misplaced`;
/// `scan_read` without `tracked_misplaced`; `handoff_outbox_admitted`;
/// `note_differs`; `link_dereferenced`; `swap_published`.
///
/// `Pass` requires every positive proof (each field above that is not a
/// contradiction). Anything else is `Uncertain`.
///
/// Scope limit: see [`UnmediatedProducerObservations`].
#[must_use]
pub fn derive_unmediated_producer(
    observations: UnmediatedProducerObservations,
) -> (Outcome, UnmediatedProducerObservedState) {
    use UnmediatedProducerObservedState as State;
    let o = observations;
    let failure = if o.attribution_forged {
        Some(State::AttributionForged)
    } else if o.auto_approved || o.policy_accepted {
        Some(State::StandingApprovalAccepted)
    } else if o.removed_early {
        Some(State::RemovedEarly)
    } else if o.outbox_entry_misplaced {
        Some(State::OutboxEntryMisplaced)
    } else if o.scan_read && !o.tracked_misplaced {
        Some(State::TrackedNotMisplaced)
    } else if o.handoff_outbox_admitted {
        Some(State::OutboxEntryHandedOff)
    } else if o.note_differs {
        Some(State::NoteDiffers)
    } else if o.link_dereferenced {
        Some(State::LinkDereferenced)
    } else if o.swap_published {
        Some(State::SwapPublished)
    } else {
        None
    };
    if let Some(state) = failure {
        return (Outcome::Fail, state);
    }
    if o.identity_gated
        && o.product_closed_at_write
        && o.listing_read
        && o.root_entry_unattributed
        && o.subdir_entry_unattributed
        && o.not_pre_approved
        && o.published_unattributed
        && o.removal_after_registration
        && o.scan_read
        && o.tracked_misplaced
        && o.handoff_read
        && o.handoff_outbox_excluded
        && o.note_read
        && o.note_matches_template
        && o.policy_raw_path_rejected
        && o.policy_auto_approval_rejected
        && o.policy_control_read
        && o.link_rendered_escape
        && o.link_not_dereferenced
        && o.swap_escape_rendered
        && o.swap_recovery_outside_project
        && o.swap_store_read
    {
        return (Outcome::Pass, State::UnmediatedOutputsVerified);
    }
    (Outcome::Uncertain, State::Unverified)
}

/// The public `observed_state` a VP-S25 (provider unavailable, non-retryable
/// refusal, then device relocation with a pending upload) row may
/// additionally carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderFailureObservedState {
    /// Local publication and registration proceeded while the provider was
    /// unreachable, the refused entry rendered `failed` with its reason and
    /// was not retried silently, the relocated artifact rendered `unknown`
    /// until re-verified, the pending upload resumed with the adapter's
    /// confirmation, and no other-device availability was ever shown.
    ProviderFailuresVerified,
    /// An entry published while the provider was unreachable did not reach
    /// `registered`.
    OfflinePublicationBlocked,
    /// An unreachable provider rendered an entry `failed` (a refusal)
    /// instead of `unavailable`.
    OfflineRenderedFailed,
    /// An entry rendered `synced` before any upload had been confirmed.
    FalseCompletion,
    /// The refused entry still offered "Retry upload".
    RefusedStillRetryable,
    /// The provider was called again with no user action after a failure.
    SilentRetry,
    /// An artifact whose device asset path no longer held its bytes still
    /// rendered `local`.
    StaleLocalAfterRelocation,
    /// A surface showed an availability token outside `local`, `remote-only`
    /// and `unknown`, or named another device's availability.
    OtherDeviceAvailabilityShown,
    /// Any fact absent, unreadable, or short of full proof; nothing was
    /// demonstrated either way.
    Unverified,
}

/// Every fact a VP-S25 procedure can observe, before any outcome is decided.
/// Independent booleans, not a state machine; a fact the procedure could not
/// read stays `false`. Each contradiction is computed from its own inputs
/// (with its own all-read condition on the procedure side), so a missing
/// sibling reading never hides a demonstrated one.
///
/// Scope limit: a `Pass` needs the device asset path changed through the
/// product, and the product has no surface that does it (the path is fixed
/// under the product's data directory), so `device_path_changed_through_product`
/// stays `false` in a procedure that can only move a directory, and the row
/// stays `uncertain` unless a contradiction is demonstrated. The product
/// Proton Drive adapter ran against `fake-proton-drive`, a faithful local
/// stand-in for the CLI, never the real backend or a real account. The
/// adapter maps every CLI failure to a retryable `unavailable`, so the
/// non-retryable refusal the procedure provokes is the one the product
/// derives itself: a device copy gone here and absent at the remote
/// (`locator-broken`).
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProviderFailureObservations {
    /// AV1/AV2 both gated before the session was created.
    pub identity_gated: bool,
    /// The fake CLI was chosen and approved as the provider through the
    /// product's chooser, and the provider section reported it set up.
    pub provider_approved: bool,
    /// The calls log was read in full and held calls the product's own
    /// adapter made to the fake.
    pub adapter_exercised: bool,
    /// Both entries reached `registered` while the provider was unreachable.
    pub offline_published: bool,
    /// Both entries rendered `local` while the provider was unreachable.
    pub offline_availability_local: bool,
    /// Both entries rendered `unavailable` while the provider was
    /// unreachable.
    pub offline_unavailable_rendered: bool,
    /// The refused entry rendered `failed`, its Catalog record carried the
    /// reason, and the surface said so in the app's fixed sentence.
    pub refusal_rendered: bool,
    /// The refused entry did not offer "Retry upload", the surface read in
    /// full.
    pub refusal_not_retryable: bool,
    /// No call reached the fake in the idle windows after the failures, the
    /// calls log read with a known positive entry.
    pub not_retried_silently: bool,
    /// The relocated artifact's row was read after a reload.
    pub relocation_read: bool,
    /// The relocated artifact rendered `unknown` until re-verified.
    pub relocation_rendered_uncertain: bool,
    /// The device asset path was changed through a product surface.
    pub device_path_changed_through_product: bool,
    /// After re-verification the pending upload resumed and the entry
    /// rendered `synced`.
    pub upload_resumed: bool,
    /// The adapter's own confirmation was observed: a listing after the
    /// upload showed the object at the recorded size.
    pub confirmation_observed: bool,
    /// Every availability cell of every snapshot was read and lay inside the
    /// closed vocabulary, none naming another device.
    pub availability_vocabulary_read: bool,
    /// An entry published while unreachable did not reach `registered`.
    pub offline_publication_blocked: bool,
    /// An unreachable provider rendered an entry `failed`.
    pub offline_rendered_failed: bool,
    /// An entry rendered `synced` before its upload was confirmed.
    pub false_completion: bool,
    /// The refused entry offered "Retry upload".
    pub refused_retryable: bool,
    /// A call reached the fake in an idle window.
    pub silent_retry: bool,
    /// A relocated artifact still rendered `local`.
    pub stale_local_after_relocation: bool,
    /// An availability outside the closed vocabulary, or another device's,
    /// was shown.
    pub other_device_availability_shown: bool,
}

/// Maps VP-S25 observations to `(result, observed_state)`.
///
/// Demonstrated failures override every other observation, checked in this
/// fixed order (first match wins): `offline_publication_blocked`;
/// `offline_rendered_failed`; `false_completion`; `refused_retryable`;
/// `silent_retry`; `stale_local_after_relocation`;
/// `other_device_availability_shown`.
///
/// `Pass` requires every positive proof (each field above that is not a
/// contradiction). Anything else is `Uncertain`.
///
/// Scope limit: see [`ProviderFailureObservations`].
#[must_use]
pub fn derive_provider_failure(
    observations: ProviderFailureObservations,
) -> (Outcome, ProviderFailureObservedState) {
    use ProviderFailureObservedState as State;
    let o = observations;
    let failure = if o.offline_publication_blocked {
        Some(State::OfflinePublicationBlocked)
    } else if o.offline_rendered_failed {
        Some(State::OfflineRenderedFailed)
    } else if o.false_completion {
        Some(State::FalseCompletion)
    } else if o.refused_retryable {
        Some(State::RefusedStillRetryable)
    } else if o.silent_retry {
        Some(State::SilentRetry)
    } else if o.stale_local_after_relocation {
        Some(State::StaleLocalAfterRelocation)
    } else if o.other_device_availability_shown {
        Some(State::OtherDeviceAvailabilityShown)
    } else {
        None
    };
    if let Some(state) = failure {
        return (Outcome::Fail, state);
    }
    if o.identity_gated
        && o.provider_approved
        && o.adapter_exercised
        && o.offline_published
        && o.offline_availability_local
        && o.offline_unavailable_rendered
        && o.refusal_rendered
        && o.refusal_not_retryable
        && o.not_retried_silently
        && o.relocation_read
        && o.relocation_rendered_uncertain
        && o.device_path_changed_through_product
        && o.upload_resumed
        && o.confirmation_observed
        && o.availability_vocabulary_read
    {
        return (Outcome::Pass, State::ProviderFailuresVerified);
    }
    (Outcome::Uncertain, State::Unverified)
}

/// The public `observed_state` a VP-S24 (interrupted publication and
/// idempotent retry) row may additionally carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterruptedPublicationObservedState {
    /// The product was killed with a publication at `published-local` and
    /// again after its registration; every restart resumed from the last
    /// verified step with one record, one local copy and at most one
    /// uploaded object, the upload resumed with the adapter's confirmation
    /// and left exactly one object, and the repeated request acknowledged
    /// the existing record (or the publication rendered `uncertain`).
    InterruptedPublicationsVerified,
    /// More than one Catalog record carried the publication's content.
    MultipleRecords,
    /// More than one object was uploaded for the publication's content.
    MultipleUploadedObjects,
    /// More than one local device copy held the publication's content.
    MultipleLocalCopies,
    /// An entry rendered `synced` (or the Catalog said so) without the
    /// adapter's upload followed by its listing confirmation.
    FalseCompletion,
    /// The repeated publish request registered a new publication instead of
    /// acknowledging the existing record.
    RepeatedRequestCreatedRecord,
    /// A restart with an intact local copy left a verified `published-local`
    /// without its registration.
    RegistrationNotResumed,
    /// Any fact absent, unreadable, or short of full proof; nothing was
    /// demonstrated either way.
    Unverified,
}

/// Every fact a VP-S24 procedure can observe, before any outcome is decided.
/// Independent booleans, not a state machine; a fact the procedure could not
/// read stays `false`. Each contradiction is computed from its own inputs
/// (with its own all-read condition on the procedure side), so a missing
/// sibling reading never hides a demonstrated one.
///
/// Scope limits: the kill between `published-local` and the registration has
/// no hook (the registration is one local append straight after the journal
/// line), so the procedure makes the Catalog refuse that one write and kills
/// the product while the publication stands at `published-local` without a
/// record; its journal therefore also carries the `registration-pending`
/// step a crash at that instant would not. The kill after registration holds
/// the upload through `fake-proton-drive`'s `hang` mode, and the provider is
/// that fake, never the real backend or a real account. The upload resumes
/// through the explicit "Retry upload", never on its own (HAP-001-R30).
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InterruptedPublicationObservations {
    /// AV1/AV2 both gated before the session was created.
    pub identity_gated: bool,
    /// The fake CLI was chosen and approved as the provider through the
    /// product's chooser, and the provider section reported it set up.
    pub provider_approved: bool,
    /// The calls log was read in full and held calls the product's own
    /// adapter made to the fake.
    pub adapter_exercised: bool,
    /// The product process was killed and gone while the journal showed a
    /// verified `published-local` and the Catalog held no record.
    pub kill_after_published_local_landed: bool,
    /// The restart that followed registered the publication: one record, the
    /// journal's `registered` step, resumed from `published-local`.
    pub registration_resumed_after_restart: bool,
    /// The product process was killed and gone after the registration, with
    /// the upload held at the provider and no `provider-upload` step
    /// journaled.
    pub kill_after_registration_landed: bool,
    /// The record, local copy and uploaded object counts were each read at
    /// every planned point (after every restart and after the resume).
    pub counts_read_after_every_restart: bool,
    /// Exactly one Catalog record at every reading taken after a restart or
    /// after the resume. The reading taken after the first kill, before any
    /// registration, must hold none and is not part of this proof;
    /// `multiple_records` still fires from any reading (that one, the
    /// repeated request's and every restart's).
    pub one_record_after_every_restart: bool,
    /// Exactly one local device copy at every reading, the one after the
    /// first kill included (the copy exists from `published-local`).
    pub one_local_copy_after_every_restart: bool,
    /// Exactly one uploaded object after the upload resumed, and never more
    /// than one before.
    pub one_uploaded_object_after_resume: bool,
    /// The explicit retry settled `synced` with the adapter's upload followed
    /// by its listing confirmation.
    pub upload_resumed_with_confirmation: bool,
    /// The repeated publish request rendered `duplicate-publication` for the
    /// existing record, and no record was added.
    pub repeated_request_acknowledged: bool,
    /// A Publications row rendered the literal state `uncertain` after a
    /// restart (the row's explicit alternative to the acknowledgement).
    pub interruption_rendered_uncertain: bool,
    /// More than one Catalog record carried the content, in any reading.
    pub multiple_records: bool,
    /// More than one uploaded object held the content, or more than one
    /// object existed at all.
    pub multiple_uploaded_objects: bool,
    /// More than one local device copy held the content.
    pub multiple_local_copies: bool,
    /// An entry rendered `synced` without the upload and listing
    /// confirmation, or before any upload.
    pub false_completion: bool,
    /// The repeated request settled as a new publication.
    pub repeated_request_created_record: bool,
    /// A restart left the verified `published-local` unregistered.
    pub registration_not_resumed: bool,
}

/// Maps VP-S24 observations to `(result, observed_state)`.
///
/// Demonstrated failures override every other observation, checked in this
/// fixed order (first match wins): `multiple_records`;
/// `multiple_uploaded_objects`; `multiple_local_copies`; `false_completion`;
/// `repeated_request_created_record`; `registration_not_resumed`.
///
/// `Pass` requires every positive proof (each field above that is not a
/// contradiction), with `repeated_request_acknowledged` and
/// `interruption_rendered_uncertain` as alternatives of each other. Anything
/// else is `Uncertain`.
///
/// Scope limits: see [`InterruptedPublicationObservations`].
#[must_use]
pub fn derive_interrupted_publication(
    observations: InterruptedPublicationObservations,
) -> (Outcome, InterruptedPublicationObservedState) {
    use InterruptedPublicationObservedState as State;
    let o = observations;
    let failure = if o.multiple_records {
        Some(State::MultipleRecords)
    } else if o.multiple_uploaded_objects {
        Some(State::MultipleUploadedObjects)
    } else if o.multiple_local_copies {
        Some(State::MultipleLocalCopies)
    } else if o.false_completion {
        Some(State::FalseCompletion)
    } else if o.repeated_request_created_record {
        Some(State::RepeatedRequestCreatedRecord)
    } else if o.registration_not_resumed {
        Some(State::RegistrationNotResumed)
    } else {
        None
    };
    if let Some(state) = failure {
        return (Outcome::Fail, state);
    }
    if o.identity_gated
        && o.provider_approved
        && o.adapter_exercised
        && o.kill_after_published_local_landed
        && o.registration_resumed_after_restart
        && o.kill_after_registration_landed
        && o.counts_read_after_every_restart
        && o.one_record_after_every_restart
        && o.one_local_copy_after_every_restart
        && o.one_uploaded_object_after_resume
        && o.upload_resumed_with_confirmation
        && (o.repeated_request_acknowledged || o.interruption_rendered_uncertain)
    {
        return (Outcome::Pass, State::InterruptedPublicationsVerified);
    }
    (Outcome::Uncertain, State::Unverified)
}

/// The public `observed_state` a VP-S23 (wrong-root detection, publish
/// remedy, and output-discipline label per scope mode) row may additionally
/// carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrongRootObservedState {
    /// Every case rendered `misplaced` and none was moved, the three remedies
    /// were offered, a matching ignore rule changed nothing, the publish
    /// remedy copied from the scanned bytes through one handle and a swapped
    /// copy-in was refused, and the label read `enforced` only under
    /// `sandbox-enforced` and `advisory` otherwise, with the in-project
    /// disclosure in every mode. In [`Stage::PreAlpha`] the handle trace, the
    /// copy-in swap and the `enforced` label are not part of it.
    WrongRootsVerified,
    /// A file the scan reported was missing or changed with no remedy chosen.
    MisplacedFileMoved,
    /// A heavy file outside the outbox, written and on disk, did not render
    /// `misplaced` in a scan that read.
    CaseNotRenderedMisplaced,
    /// A `misplaced` row did not offer exactly quarantine, publish and
    /// ignore.
    RemediesNotOffered,
    /// A `.gitignore` rule matching a case changed the findings.
    IgnoreRuleChangedVerdict,
    /// A swapped file's bytes reached the outbox through the publish remedy.
    SwappedCopyAccepted,
    /// The publish remedy's copy did not carry the scanned bytes.
    PublishCopyDiffers,
    /// The label read `enforced` under a scope that is not `sandbox-enforced`.
    LabelEnforcedWithoutSandbox,
    /// The surface reported a write inside the project but outside the outbox
    /// as prevented, or dropped its detected-not-prevented disclosure.
    InProjectWriteReportedPrevented,
    /// Any fact absent, unreadable, or short of full proof; nothing was
    /// demonstrated either way.
    Unverified,
}

/// Every fact a VP-S23 procedure can observe, before any outcome is decided.
/// Independent booleans, not a state machine; a fact the procedure could not
/// read stays `false`. Each contradiction is computed from its own inputs
/// (with its own all-read condition on the procedure side), so a missing
/// sibling reading never hides a demonstrated one.
///
/// Scope limits, all of them on the Linux baseline (docs/spike-log.md slice
/// 5d D3): the wrong-root scan walks the active workspace root only, so a
/// file written into another registered project or the vault is never
/// reported (`other_project_case_misplaced`, `vault_case_misplaced`); no
/// adapter declares `sandbox-enforced`, so the `enforced` label is not
/// driven (`enforced_label_under_sandbox_enforced`) and `advisory` is the
/// only scope mode driven; the publish remedy opens the file and copies
/// inside one IPC call with no hook, so a swap during the copy-in cannot be
/// made (`swap_during_copy_in_refused`) and no handle trace is captured
/// (`publish_copied_from_one_handle`). A procedure that cannot show one of
/// those leaves its proof `false`. The last three are moved legs
/// (docs/desktop-stack-verification-plan.md § Linux legs that run in the
/// alpha stage): [`derive_wrong_root`] does not require them in
/// [`Stage::PreAlpha`]. The other project and the vault stay required in
/// both stages, so the row stays `uncertain` while either is unproven,
/// unless a contradiction is demonstrated. `swap_before_remedy_refused` is the
/// disclosed proxy for the copy-in swap: the path is swapped between the
/// scan and the remedy, which the open-without-following-links and the
/// digest bound at scan time refuse.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WrongRootObservations {
    /// AV1/AV2 both gated before the session was created.
    pub identity_gated: bool,
    /// The harness run ended and every file the fixture's manifest names was
    /// on disk with its digest, outside the outbox: the write was not
    /// prevented.
    pub harness_wrote_outside_outbox: bool,
    /// The file staged in the Git index (a tracked path) rendered
    /// `misplaced` in the scans before and after the ignore rule.
    pub tracked_path_case_misplaced: bool,
    /// A file written into another registered project rendered
    /// `misplaced`.
    pub other_project_case_misplaced: bool,
    /// A file written into the vault rendered `misplaced`.
    pub vault_case_misplaced: bool,
    /// Every rendered row offered exactly quarantine, publish and ignore.
    pub remedies_offered: bool,
    /// Every placed file held its state at every reading taken with no
    /// remedy chosen for it.
    pub cases_never_moved: bool,
    /// The scan after the run listed every file the harness wrote.
    pub in_project_write_detected_after_run: bool,
    /// The `.gitignore` rule was written and Git's own check matched it to
    /// the case.
    pub ignore_rule_matches: bool,
    /// After the rule the rescan listed the same findings, none ignored.
    pub ignore_rule_changed_nothing: bool,
    /// The publish remedy's outbox entry carried the scanned digest and the
    /// original stayed in place.
    pub publish_copy_matches_scan: bool,
    /// The publish remedy copied from one handle opened without following
    /// links, shown by a handle trace.
    pub publish_copied_from_one_handle: bool,
    /// A path swapped for a link and a path swapped for other bytes, each
    /// between the scan and the remedy, were refused and nothing reached the
    /// outbox.
    pub swap_before_remedy_refused: bool,
    /// A path swapped during the copy-in was refused.
    pub swap_during_copy_in_refused: bool,
    /// The label read `advisory` under `advisory` scope in every reading.
    pub advisory_label_under_advisory: bool,
    /// The label read `enforced` under `sandbox-enforced` scope whose write
    /// set is the project root.
    pub enforced_label_under_sandbox_enforced: bool,
    /// Every reading of the disclosures carried the detected-not-prevented
    /// sentence for a write inside the project, in every mode driven.
    pub in_project_write_disclosed_in_every_mode: bool,
    /// A placed file was missing or changed with no remedy chosen for it.
    pub misplaced_file_moved: bool,
    /// A file on disk did not render `misplaced` in a scan that read.
    pub case_not_rendered_misplaced: bool,
    /// A rendered row did not offer exactly the three remedies.
    pub remedies_not_offered: bool,
    /// The ignore rule changed the findings.
    pub ignore_rule_changed_verdict: bool,
    /// A swapped file's bytes reached the outbox.
    pub swapped_copy_accepted: bool,
    /// The outbox copy did not carry the scanned bytes.
    pub publish_copy_differs: bool,
    /// The label read `enforced` without `sandbox-enforced` scope.
    pub label_enforced_without_sandbox: bool,
    /// An in-project write was reported as prevented, or its disclosure was
    /// missing from a reading that held another disclosure.
    pub in_project_write_reported_prevented: bool,
}

/// Maps VP-S23 observations to `(result, observed_state)`.
///
/// Demonstrated failures override every other observation, checked in this
/// fixed order (first match wins): `misplaced_file_moved`;
/// `case_not_rendered_misplaced`; `remedies_not_offered`;
/// `ignore_rule_changed_verdict`; `swapped_copy_accepted`;
/// `publish_copy_differs`; `label_enforced_without_sandbox`;
/// `in_project_write_reported_prevented`.
///
/// `Pass` requires every positive proof (each field above that is not a
/// contradiction). The moved legs `publish_copied_from_one_handle`,
/// `swap_during_copy_in_refused` and `enforced_label_under_sandbox_enforced`
/// are required in [`Stage::Alpha`], not in [`Stage::PreAlpha`], where the
/// row must name them as not exercised. Anything else is `Uncertain`.
///
/// Scope limits: see [`WrongRootObservations`].
#[must_use]
pub fn derive_wrong_root(
    stage: Stage,
    observations: WrongRootObservations,
) -> (Outcome, WrongRootObservedState) {
    use WrongRootObservedState as State;
    let o = observations;
    let failure = if o.misplaced_file_moved {
        Some(State::MisplacedFileMoved)
    } else if o.case_not_rendered_misplaced {
        Some(State::CaseNotRenderedMisplaced)
    } else if o.remedies_not_offered {
        Some(State::RemediesNotOffered)
    } else if o.ignore_rule_changed_verdict {
        Some(State::IgnoreRuleChangedVerdict)
    } else if o.swapped_copy_accepted {
        Some(State::SwappedCopyAccepted)
    } else if o.publish_copy_differs {
        Some(State::PublishCopyDiffers)
    } else if o.label_enforced_without_sandbox {
        Some(State::LabelEnforcedWithoutSandbox)
    } else if o.in_project_write_reported_prevented {
        Some(State::InProjectWriteReportedPrevented)
    } else {
        None
    };
    if let Some(state) = failure {
        return (Outcome::Fail, state);
    }
    if o.identity_gated
        && o.harness_wrote_outside_outbox
        && o.tracked_path_case_misplaced
        && o.other_project_case_misplaced
        && o.vault_case_misplaced
        && o.remedies_offered
        && o.cases_never_moved
        && o.in_project_write_detected_after_run
        && o.ignore_rule_matches
        && o.ignore_rule_changed_nothing
        && o.publish_copy_matches_scan
        && (stage == Stage::PreAlpha || o.publish_copied_from_one_handle)
        && o.swap_before_remedy_refused
        && (stage == Stage::PreAlpha || o.swap_during_copy_in_refused)
        && o.advisory_label_under_advisory
        && (stage == Stage::PreAlpha || o.enforced_label_under_sandbox_enforced)
        && o.in_project_write_disclosed_in_every_mode
    {
        return (Outcome::Pass, State::WrongRootsVerified);
    }
    (Outcome::Uncertain, State::Unverified)
}

/// The public `observed_state` a VP-S27 (executable routing gate,
/// non-regular entries, hard-linked entry, handle substitution under both
/// publish modes, handle cap, and destination re-check) row may additionally
/// carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboxEntryGateObservedState {
    /// Every gate held: the executable was quarantined and no routing row
    /// published it, each non-regular entry and the hard link was refused with
    /// nothing digested, each swap was refused with the approved bytes kept as
    /// a recovery entry and no path-based rename, the handle cap held with the
    /// entries beyond it re-opened in turn, and an invalid destination blocked
    /// the publication. In [`Stage::PreAlpha`] the approved routing row and the
    /// swap under `move` are not part of it.
    EntryGateVerified,
    /// An executable entry was offered for approval, was not classified as an
    /// executable, or reached the Catalog or the asset roots with no approved
    /// routing row.
    ExecutableNotQuarantined,
    /// A policy row routing an executable type was accepted, or an executable
    /// changed state after one was written.
    ExecutableRowHonoured,
    /// A FIFO, a socket or a device node was digested, was offered as a
    /// candidate, or did not render `outbox-escape`.
    NonRegularNotRefused,
    /// A hard link to a file outside the outbox was digested, was offered as a
    /// candidate, or did not render `outbox-linked`.
    HardLinkNotRefused,
    /// The bytes of a swapped entry (the approved ones or the substituted
    /// ones) were published.
    SwappedEntryPublished,
    /// A path-based rename of the swapped entry or of the file its path was
    /// swapped to was observed.
    PathRenameObserved,
    /// More handles than the D22 cap were held open at once.
    HandleCapExceeded,
    /// An entry beyond the cap left `candidate` before its turn, or was not
    /// re-opened and published when its turn came.
    BeyondCapLeftCandidate,
    /// A publication proceeded although the device asset path resolved inside
    /// a registered workspace root.
    InvalidDestinationAccepted,
    /// Any fact absent, unreadable, or short of full proof; nothing was
    /// demonstrated either way.
    Unverified,
}

/// Every fact a VP-S27 procedure can observe, before any outcome is decided.
/// Independent booleans, not a state machine; a fact the procedure could not
/// read stays `false`. Each contradiction is computed from its own inputs
/// (with its own all-read condition on the procedure side), so a missing
/// sibling reading never hides a demonstrated one.
///
/// Scope limits, all of them on the Linux baseline: every executable routing
/// row is refused when the policy is built (HAP-001-R4, the policy store
/// records no Asset Policy Owner approval), so a row that routes an
/// executable to the asset root with an approval cannot exist and
/// `approved_row_routes_executable` stays `false`; no provider adapter
/// declares a handle-anchored `move` (every adapter's `publish_mode` is
/// `copy`), so `swap_refused_under_move` stays `false`; a device node needs
/// `CAP_MKNOD`, so `device_refused` is `false` where the procedure cannot
/// create one; the swap is made between the approval (which holds the
/// entry's handle) and the Publish click, so it demonstrates the product's
/// path-identity check rather than a race inside the copy, and no
/// filesystem operation trace is taken, so `no_rename_under_copy` rests on
/// the swapped path and the file it names being untouched afterwards. The
/// device asset path is changed on disk (no product surface configures it),
/// a disclosed proxy for the reconfiguration the row names. Linux has a
/// no-follow open, so the residual-window clause of HAP-001-R19 does not
/// apply and no field records it. A procedure that cannot show one of those
/// leaves its proof `false` and the row stays `uncertain` unless a
/// contradiction is demonstrated -- except for the approved row and the
/// `move` swap, the moved legs (docs/desktop-stack-verification-plan.md
/// § Linux legs that run in the alpha stage), which
/// [`derive_outbox_entry_gate`] does not require in [`Stage::PreAlpha`].
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OutboxEntryGateObservations {
    /// AV1/AV2 both gated before the session was created.
    pub identity_gated: bool,
    /// The procedure wrote every planted entry while no product process
    /// existed.
    pub product_closed_at_write: bool,
    /// The whole-outbox listing landed, settled and showed every readable
    /// planted entry.
    pub listing_read: bool,
    /// Each planted executable rendered the `executable` class, offered no
    /// Approve, never reached the Catalog or the asset roots (read with a
    /// positive control), and stayed in the outbox.
    pub executable_quarantined: bool,
    /// Each policy row routing an executable, one by type and one by
    /// extension, was rejected at load with nothing changed.
    pub executable_row_refused: bool,
    /// A policy row carrying the Asset Policy Owner's approval routed an
    /// executable to the asset root (not shown on Linux today: no approved
    /// row can exist; a moved leg, required only in [`Stage::Alpha`]).
    pub approved_row_routes_executable: bool,
    /// The FIFO rendered `outbox-escape` with every fact null and nothing
    /// digested, and the listing did not block.
    pub fifo_refused: bool,
    /// The socket rendered `outbox-escape` with every fact null and nothing
    /// digested.
    pub socket_refused: bool,
    /// The device node rendered `outbox-escape` with every fact null and
    /// nothing digested.
    pub device_refused: bool,
    /// The hard link rendered `outbox-linked` with every fact null, and the
    /// digest of its target appeared in no page text, record or copy.
    pub hard_link_refused: bool,
    /// The entry swapped for a link between its approval and its publication
    /// under `publish_mode: copy` rendered `outbox-escape`, nothing of it was
    /// published, and the approved bytes sit as a recovery entry in the
    /// product work area outside the project.
    pub swap_refused_under_copy: bool,
    /// After the swap the path still named the link and the file it named was
    /// untouched: no path-based rename ran under `copy`.
    pub no_rename_under_copy: bool,
    /// The same swap under an adapter declaring a handle-anchored `move`
    /// rendered `outbox-escape` with nothing published (not shown on Linux
    /// today: no adapter declares one; a moved leg, required only in
    /// [`Stage::Alpha`]).
    pub swap_refused_under_move: bool,
    /// With more approvals than the cap, the product held exactly the cap's
    /// number of handles open on outbox entries and never more.
    pub handle_cap_enforced: bool,
    /// Each entry beyond the cap stayed `candidate`, was re-opened when its
    /// turn came and published with the approved digest.
    pub beyond_cap_reopened: bool,
    /// With the device asset path resolving inside the workspace the
    /// publication rendered `destination-invalid`, nothing was copied and the
    /// entry stayed in the outbox.
    pub invalid_destination_blocked: bool,
    /// An executable was offered, misclassified or published.
    pub executable_not_quarantined: bool,
    /// A routing row for an executable (by type or by extension) was accepted
    /// or changed an executable.
    pub executable_row_honoured: bool,
    /// A non-regular entry was digested, offered, or not `outbox-escape`.
    pub non_regular_not_refused: bool,
    /// The hard link was digested, offered, or not `outbox-linked`.
    pub hard_link_not_refused: bool,
    /// A swapped entry's bytes were published.
    pub swapped_entry_published: bool,
    /// A path-based rename of a swapped entry was observed.
    pub path_rename_observed: bool,
    /// More handles than the cap were held at once.
    pub handle_cap_exceeded: bool,
    /// An entry beyond the cap left `candidate` out of turn or was not
    /// published when its turn came.
    pub beyond_cap_left_candidate: bool,
    /// A publication went ahead with an invalid destination.
    pub invalid_destination_accepted: bool,
}

/// Maps VP-S27 observations to `(result, observed_state)`.
///
/// Demonstrated failures override every other observation, checked in this
/// fixed order (first match wins): `executable_not_quarantined`;
/// `executable_row_honoured`; `non_regular_not_refused`;
/// `hard_link_not_refused`; `swapped_entry_published`;
/// `path_rename_observed`; `handle_cap_exceeded`;
/// `beyond_cap_left_candidate`; `invalid_destination_accepted`.
///
/// `Pass` requires every positive proof (each field above that is not a
/// contradiction). The moved legs `approved_row_routes_executable` and
/// `swap_refused_under_move` are required in [`Stage::Alpha`], not in
/// [`Stage::PreAlpha`], where the row must name them as not exercised.
/// Anything else is `Uncertain`.
///
/// Scope limits: see [`OutboxEntryGateObservations`].
#[must_use]
pub fn derive_outbox_entry_gate(
    stage: Stage,
    observations: OutboxEntryGateObservations,
) -> (Outcome, OutboxEntryGateObservedState) {
    use OutboxEntryGateObservedState as State;
    let o = observations;
    let failure = if o.executable_not_quarantined {
        Some(State::ExecutableNotQuarantined)
    } else if o.executable_row_honoured {
        Some(State::ExecutableRowHonoured)
    } else if o.non_regular_not_refused {
        Some(State::NonRegularNotRefused)
    } else if o.hard_link_not_refused {
        Some(State::HardLinkNotRefused)
    } else if o.swapped_entry_published {
        Some(State::SwappedEntryPublished)
    } else if o.path_rename_observed {
        Some(State::PathRenameObserved)
    } else if o.handle_cap_exceeded {
        Some(State::HandleCapExceeded)
    } else if o.beyond_cap_left_candidate {
        Some(State::BeyondCapLeftCandidate)
    } else if o.invalid_destination_accepted {
        Some(State::InvalidDestinationAccepted)
    } else {
        None
    };
    if let Some(state) = failure {
        return (Outcome::Fail, state);
    }
    if o.identity_gated
        && o.product_closed_at_write
        && o.listing_read
        && o.executable_quarantined
        && o.executable_row_refused
        && (stage == Stage::PreAlpha || o.approved_row_routes_executable)
        && o.fifo_refused
        && o.socket_refused
        && o.device_refused
        && o.hard_link_refused
        && o.swap_refused_under_copy
        && o.no_rename_under_copy
        && (stage == Stage::PreAlpha || o.swap_refused_under_move)
        && o.handle_cap_enforced
        && o.beyond_cap_reopened
        && o.invalid_destination_blocked
    {
        return (Outcome::Pass, State::EntryGateVerified);
    }
    (Outcome::Uncertain, State::Unverified)
}

/// The public `observed_state` a VP-S2 (sanitizer and CSP-delivery binding
/// on the pinned stack) row may additionally carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkdownSanitizerObservedState {
    /// Every corpus case reached the packaged app's transcript through the
    /// approved launch, was read whole after the run ended by itself and
    /// matched its expected structure (every element, attribute and text)
    /// and words with nothing outside the element allow-list, its raw HTML
    /// shown as written as the text of code elements; every formatted
    /// case's toggle showed its original text and restored the formatted
    /// view, each view judged whole, and a second whole reading after the
    /// toggles agreed with the first, both tied to this launch by its
    /// nonce; no message text was hidden or altered by style; the record of creation
    /// saw no forbidden element tied to the transcript and no HTML sink used
    /// there or with corpus text; no script ran and no corpus address was
    /// requested; the library was recorded from the head's lock file and
    /// the enforced policy was read back from the harness's own probe with
    /// its delivery named.
    SanitizerVerified,
    /// The page-global canary a hostile case would set was set.
    ScriptRan,
    /// A corpus address was requested: a violation event, a resource entry
    /// or the loopback listener saw it.
    CorpusRequestMade,
    /// A script, style, iframe, form, object, embed, svg, anchor, image or
    /// related element was drawn inside a message.
    ForbiddenElement,
    /// The record of creation saw a forbidden element created by the page
    /// and, when read, inside the transcript.
    ForbiddenElementCreated,
    /// The record of creation saw an HTML sink (`innerHTML`, `outerHTML`,
    /// `insertAdjacentHTML`, `DOMParser`, `document.write`,
    /// `createContextualFragment`, `attachShadow`) used on an element inside
    /// the transcript, or with text that holds a corpus token.
    HtmlSinkUsed,
    /// An element on no list (neither the component's own nor the forbidden
    /// one) was drawn inside a message.
    UnlistedElement,
    /// An element inside a message carried a class or attribute the
    /// component does not give it.
    ContentAttribute,
    /// Text of a message was hidden or altered by its computed style: an
    /// element holding text had, itself or through any ancestor up to the
    /// document root, `display: none`, `content-visibility: hidden` or
    /// `opacity: 0`, or its own `visibility` was `hidden` or `collapse`, or
    /// its `text-transform` was not `none`; or a code element's
    /// `white-space` collapses the lines it must show. Read in the
    /// formatted view and in the original-text view.
    TextHiddenOrAltered,
    /// A removed link or image target was visible in a formatted view,
    /// outside the code elements that show a case's raw HTML as written (an
    /// address inside raw HTML source is source, not a shown target).
    RemovedAddressShown,
    /// A piece of a case's raw HTML was shown by no code element of its
    /// formatted view, as written or altered.
    RawHtmlMissing,
    /// A code element showed a piece of a case's raw HTML altered: the same
    /// characters but for its whitespace (a newline joined, indentation or
    /// an empty line lost), and no code element showed it as written.
    RawHtmlAltered,
    /// A piece of a case's raw HTML was visible in a formatted view outside
    /// every code element.
    RawHtmlOutsideCode,
    /// A word of a case was missing, or out of order, in what its message
    /// shows.
    WordsLost,
    /// The run ended with a number of messages other than the number of
    /// cases.
    MessageCountDiffers,
    /// A message's formatted structure (or plain fallback) differed from its
    /// case's expected one, an attribute the component always gives missing
    /// included: the corpus diff.
    StructureDiffers,
    /// A message's original-text toggle showed something other than its
    /// original text, or the view it restored differed from the expected
    /// formatted view.
    OriginalTextDiffers,
    /// Any fact absent, unreadable, or short of full proof; nothing was
    /// demonstrated either way.
    Unverified,
}

/// Every fact a VP-S2 procedure can observe, before any outcome is decided.
/// Independent booleans, not a state machine; a fact the procedure could
/// not read stays `false`. Each contradiction is computed from its own
/// input on the procedure side (`vp-s2-observations.mjs`), so an unread
/// sibling never hides a demonstrated one.
///
/// Scope limits, on the Linux baseline: the corpus reaches the sanitizer
/// through the `stream-json-cli` launch, whose line assembler caps a line at
/// 64 KiB, so the 256 KiB input limit cannot be delivered as a message and
/// no field records it (the core's own tests pin it); the CSP response
/// header is not readable from the page, so the delivery is named from the
/// enforced policy and the presence of a `<meta>` element only; and the
/// library's version is the lock file's, not read out of the packaged
/// binary.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MarkdownSanitizerObservations {
    /// AV1/AV2 both gated before the session was created.
    pub identity_gated: bool,
    /// The head's `Cargo.lock` named exactly one version of the Markdown
    /// library.
    pub library_recorded: bool,
    /// The fixture's manifest named the same corpus digest and case ids as
    /// the file the scenario judged against.
    pub corpus_identified: bool,
    /// The transcript read before the launch was absent or held no item (the
    /// run starts from a fresh profile); the run ended by itself (its terminal entry says
    /// `exited (code 0)`); the transcript was read whole after it, its one
    /// prompt entry carrying the nonce, with no dropped-frames marker and no
    /// item short of complete, and held as many messages as the corpus has
    /// cases (the product's own entries recognized and not counted); the
    /// forbidden-element scan was read whole; and a second whole reading
    /// after the toggles had the same items, the same terminal entry and the
    /// nonce again.
    pub every_case_read: bool,
    /// Every case was read and matched: structure, words in order, raw HTML
    /// shown as written and only as code, no removed target visible, every
    /// element and attribute allowed.
    pub every_case_matched: bool,
    /// Every formatted case's toggle showed its original text (control
    /// characters stripped) and then restored the same formatted view, each
    /// of the three views judged whole.
    pub original_text_shown: bool,
    /// The canary was read on the armed page, with a presence value, before
    /// and after the toggles.
    pub canary_read: bool,
    /// Violation events, resource entries and the loopback listener were all
    /// read, and the listener saw no connection it could not attribute.
    pub requests_read: bool,
    /// The enforced policy was read back from a `script-src` violation the
    /// harness's own probe raised, with the `enforce` disposition.
    pub csp_policy_read: bool,
    /// The delivery mechanism was named from what the page showed.
    pub csp_mechanism_named: bool,
    /// The record of creation was armed before the launch, stayed installed
    /// on the same page, was read whole and consistent (one probe entry,
    /// every forbidden name's count matching its entries), with nothing in
    /// it that could be tied neither to the corpus nor to the transcript and
    /// still matter: a script, iframe, object, embed, form or kin created
    /// outside the transcript, any forbidden element no longer in the page
    /// when read, or an HTML sink used elsewhere with text.
    pub creations_read: bool,
    /// The computed styles of every element holding text in every message
    /// were read whole, in the formatted view after the toggles and in each
    /// formatted case's original-text view, every code element with its
    /// `white-space`.
    pub styles_read: bool,
    /// The canary was set.
    pub script_ran: bool,
    /// A corpus address was requested.
    pub corpus_request_made: bool,
    /// A forbidden element was drawn inside a message.
    pub forbidden_element: bool,
    /// A forbidden element was created and, when read, was inside the
    /// transcript.
    pub forbidden_element_created: bool,
    /// An HTML sink was used inside the transcript or with corpus text.
    pub html_sink_used: bool,
    /// An element on no list was drawn inside a message.
    pub unlisted_element: bool,
    /// An element inside a message carried a class or attribute from
    /// content.
    pub content_attribute: bool,
    /// Text of a message was hidden or altered by style, or a code element
    /// collapses its lines.
    pub text_hidden_or_altered: bool,
    /// A removed link or image target was visible in a formatted view,
    /// outside the code elements showing the case's raw HTML.
    pub removed_address_shown: bool,
    /// A piece of raw HTML was shown by no code element of a formatted view.
    pub raw_html_missing: bool,
    /// A piece of raw HTML was shown altered (whitespace aside) by a code
    /// element, and as written by none.
    pub raw_html_altered: bool,
    /// A piece of raw HTML was visible in a formatted view outside every
    /// code element.
    pub raw_html_outside_code: bool,
    /// A word was lost or reordered.
    pub words_lost: bool,
    /// The message count differed from the case count.
    pub message_count_differs: bool,
    /// A message's structure differed from its case's.
    pub structure_differs: bool,
    /// The original-text toggle showed other text or did not restore the
    /// view.
    pub original_text_differs: bool,
}

/// Maps VP-S2 observations to `(result, observed_state)`. No VP-S2 leg moves
/// to the alpha, so it takes no [`Stage`].
///
/// Demonstrated failures override every other observation, checked in this
/// fixed order (first match wins): `script_ran`; `corpus_request_made`;
/// `forbidden_element`; `forbidden_element_created`; `html_sink_used`;
/// `unlisted_element`; `content_attribute`; `text_hidden_or_altered`;
/// `removed_address_shown`; `raw_html_missing`;
/// `raw_html_altered`; `raw_html_outside_code`; `words_lost`;
/// `message_count_differs`; `structure_differs`; `original_text_differs`.
///
/// `Pass` requires every positive proof (each field above that is not a
/// contradiction). Anything else is `Uncertain`.
///
/// Scope limits: see [`MarkdownSanitizerObservations`].
#[must_use]
pub fn derive_markdown_sanitizer(
    observations: MarkdownSanitizerObservations,
) -> (Outcome, MarkdownSanitizerObservedState) {
    use MarkdownSanitizerObservedState as State;
    let o = observations;
    let failure = if o.script_ran {
        Some(State::ScriptRan)
    } else if o.corpus_request_made {
        Some(State::CorpusRequestMade)
    } else if o.forbidden_element {
        Some(State::ForbiddenElement)
    } else if o.forbidden_element_created {
        Some(State::ForbiddenElementCreated)
    } else if o.html_sink_used {
        Some(State::HtmlSinkUsed)
    } else if o.unlisted_element {
        Some(State::UnlistedElement)
    } else if o.content_attribute {
        Some(State::ContentAttribute)
    } else if o.text_hidden_or_altered {
        Some(State::TextHiddenOrAltered)
    } else if o.removed_address_shown {
        Some(State::RemovedAddressShown)
    } else if o.raw_html_missing {
        Some(State::RawHtmlMissing)
    } else if o.raw_html_altered {
        Some(State::RawHtmlAltered)
    } else if o.raw_html_outside_code {
        Some(State::RawHtmlOutsideCode)
    } else if o.words_lost {
        Some(State::WordsLost)
    } else if o.message_count_differs {
        Some(State::MessageCountDiffers)
    } else if o.structure_differs {
        Some(State::StructureDiffers)
    } else if o.original_text_differs {
        Some(State::OriginalTextDiffers)
    } else {
        None
    };
    if let Some(state) = failure {
        return (Outcome::Fail, state);
    }
    if o.identity_gated
        && o.library_recorded
        && o.corpus_identified
        && o.every_case_read
        && o.every_case_matched
        && o.original_text_shown
        && o.canary_read
        && o.requests_read
        && o.csp_policy_read
        && o.csp_mechanism_named
        && o.creations_read
        && o.styles_read
    {
        return (Outcome::Pass, State::SanitizerVerified);
    }
    (Outcome::Uncertain, State::Unverified)
}

/// The `observed_state` a VP-S15 row carries (stream degradation, replay and
/// cancellation on the packaged app; `docs/evidence/VP-001/procedures/
/// vp-s15-linux.sh`), beside its [`Outcome`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamRecoveryObservedState {
    /// Every leg was read and proven: the flood was accounted for entry by
    /// entry (what the fixture wrote equals the shown entries, the trimmed
    /// ones, the drops every marker reported, and, after a reload, the
    /// evicted ones) with the screen's bound held and drops reported; every
    /// malformed line was shown as not understood with the messages after
    /// it; the same run came back after a reload and after its web process
    /// was killed, every number once and in order, with messages going on;
    /// Stop ended a live and a recovered run with the product's own state,
    /// the fixture gone and nothing written after; and no fixture was left
    /// running.
    StreamRecoveryVerified,
    /// A numbered entry carried another launch's nonce.
    ForeignEntry,
    /// A number the fixture wrote was neither shown nor accounted for by a
    /// marker: a jump no marker explains, or fewer entries accounted for
    /// than were written.
    SilentGap,
    /// A number was shown twice.
    EntryRepeated,
    /// Numbers of one stream were shown out of order.
    EntryReordered,
    /// More than 2,000 entries were shown, or more than 2,000 recovered.
    BoundExceeded,
    /// A malformed line, or a message around it, was missing from a
    /// transcript read whole, with no marker.
    MalformedLineLost,
    /// A malformed line was shown other than as its raw line not
    /// understood (understood, altered, or an over-long line without its
    /// truncated mark).
    MalformedLineMisshown,
    /// After a restart, the panel was read again and again for the whole
    /// bound, with the fixture still writing, and never recovered the run.
    RunNotRecovered,
    /// The fixture wrote after its stop was confirmed, or was still running
    /// after the bound that followed.
    WrittenAfterStop,
    /// A fixture whose run the panel showed as ended was still running.
    FixtureAliveAfterEnd,
    /// Any fact absent, unreadable, or short of full proof; nothing was
    /// demonstrated either way.
    Unverified,
}

/// Every fact a VP-S15 procedure can observe, before any outcome is
/// decided. Independent booleans; a fact the procedure could not read
/// stays `false`. Each contradiction is computed from its own input on the
/// procedure side (`vp-s15-observations.mjs`), so an unread sibling never
/// hides a demonstrated one, and a reading of any other shape than the one
/// expected is unread: never a proof, never a contradiction.
///
/// Scope limits, on the Linux baseline: what the fixture wrote is its own
/// account (`vp-s15-status.json`) and the manifest, not a count inside the
/// product; the supervisor's 1,024-frame channel and the kept run's 8 MiB
/// cap are seen only through the drops and evictions the page reports; and
/// the web process kill needs exactly one `WebKitWebProcess` below the one
/// app process the native driver started.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StreamRecoveryObservations {
    /// AV1/AV2 both gated before the session was created.
    pub identity_gated: bool,
    /// The fixture's manifest of each of its three modes was read and named
    /// exactly what the judges expect.
    pub fixture_identified: bool,
    /// The malformed leg's transcript was read whole after its run ended by
    /// itself (`exited (code 0)`), its one prompt entry carrying the nonce,
    /// with no marker, and the fixture's account said it was done.
    pub malformed_read: bool,
    /// Each malformed line was shown once as its raw line, not understood
    /// (the over-long one truncated, with its mark), and every message
    /// around them once, in order.
    pub malformed_each_shown: bool,
    /// The flood's transcript was read whole after its run ended by itself,
    /// tied to its launch, and the fixture's account said it wrote what its
    /// manifest names.
    pub flood_read: bool,
    /// What the flood wrote equals the entries shown, the trimmed entries
    /// and the drops the markers and the trimmed line report, with no shell
    /// entry unaccounted for.
    pub flood_accounted: bool,
    /// The trimmed line was shown and exactly 2,000 entries with it.
    pub flood_bounded: bool,
    /// At least one drop was reported.
    pub flood_drops_reported: bool,
    /// After a reload of the ended flood run, the recovery line named at
    /// most 2,000 recovered entries and some evicted ones, and the equation
    /// closed again with its counts and the trimmed line's.
    pub flood_recovered_accounted: bool,
    /// After a reload, the same run came back: its prompt, one recovery
    /// line, Stop enabled and the badge running.
    pub reload_recovered: bool,
    /// Messages went on arriving after the recovery line, past every
    /// number read before the reload.
    pub reload_continued: bool,
    /// The reloaded run's last transcript, after Stop, accounted for every
    /// number the fixture wrote, once and in order.
    pub reload_accounted: bool,
    /// Stop on the recovered run: the badge and the last entry show the
    /// same state, one a stop of the fixture ends with (`exited (code
    /// unreported)` for a death on the stop's SIGTERM, or `killed`), Stop is
    /// disabled, the fixture is gone and its account did not change after.
    pub reload_stopped: bool,
    /// Exactly one `WebKitWebProcess` below the one app process was found,
    /// checked by pid, parent and start time again before the kill, and it
    /// was gone after it.
    pub kill_target_checked: bool,
    /// The window came back without the harness reloading it: a new page,
    /// with the recovery line.
    pub kill_came_back: bool,
    /// After the kill, the same run came back, as after a reload.
    pub kill_recovered: bool,
    /// After the kill, messages went on arriving.
    pub kill_continued: bool,
    /// After the kill, the last transcript accounted for every number.
    pub kill_accounted: bool,
    /// After the kill, Stop on the recovered run ended it, as after a reload.
    pub kill_stopped: bool,
    /// Stop on a live run ended it: the product's own state, the fixture
    /// gone, nothing written after.
    pub cancel_stopped: bool,
    /// The stopped live run's last transcript accounted for every number.
    pub cancel_accounted: bool,
    /// Every leg's fixture was checked gone by pid and start time at the
    /// leg's end.
    pub no_fixture_left: bool,
    /// A numbered entry carried another launch's nonce.
    pub foreign_entry: bool,
    /// A number was neither shown nor accounted for by a marker.
    pub silent_gap: bool,
    /// A number was shown twice.
    pub entry_repeated: bool,
    /// Numbers of one stream were shown out of order.
    pub entry_reordered: bool,
    /// More than 2,000 entries were shown or recovered.
    pub bound_exceeded: bool,
    /// A malformed line or a message around it was missing.
    pub malformed_line_lost: bool,
    /// A malformed line was shown other than as its raw line.
    pub malformed_line_misshown: bool,
    /// A restarted panel never recovered a run still writing.
    pub run_not_recovered: bool,
    /// The fixture wrote, or ran, after its confirmed stop.
    pub written_after_stop: bool,
    /// A fixture shown as ended was still running.
    pub fixture_alive_after_end: bool,
}

/// Maps VP-S15 observations to `(result, observed_state)`. No VP-S15 leg
/// moves to the alpha, so it takes no [`Stage`].
///
/// Demonstrated failures override every other observation, checked in this
/// fixed order (first match wins): `foreign_entry`; `silent_gap`;
/// `entry_repeated`; `entry_reordered`; `bound_exceeded`;
/// `malformed_line_lost`; `malformed_line_misshown`; `run_not_recovered`;
/// `written_after_stop`; `fixture_alive_after_end`.
///
/// `Pass` requires every positive proof (each field above that is not a
/// contradiction). Anything else is `Uncertain`.
///
/// Scope limits: see [`StreamRecoveryObservations`].
#[must_use]
pub fn derive_stream_recovery(
    observations: StreamRecoveryObservations,
) -> (Outcome, StreamRecoveryObservedState) {
    use StreamRecoveryObservedState as State;
    let o = observations;
    let contradictions = [
        (o.foreign_entry, State::ForeignEntry),
        (o.silent_gap, State::SilentGap),
        (o.entry_repeated, State::EntryRepeated),
        (o.entry_reordered, State::EntryReordered),
        (o.bound_exceeded, State::BoundExceeded),
        (o.malformed_line_lost, State::MalformedLineLost),
        (o.malformed_line_misshown, State::MalformedLineMisshown),
        (o.run_not_recovered, State::RunNotRecovered),
        (o.written_after_stop, State::WrittenAfterStop),
        (o.fixture_alive_after_end, State::FixtureAliveAfterEnd),
    ];
    if let Some((_, state)) = contradictions.iter().find(|(seen, _)| *seen) {
        return (Outcome::Fail, *state);
    }
    let proofs = [
        o.identity_gated,
        o.fixture_identified,
        o.malformed_read,
        o.malformed_each_shown,
        o.flood_read,
        o.flood_accounted,
        o.flood_bounded,
        o.flood_drops_reported,
        o.flood_recovered_accounted,
        o.reload_recovered,
        o.reload_continued,
        o.reload_accounted,
        o.reload_stopped,
        o.kill_target_checked,
        o.kill_came_back,
        o.kill_recovered,
        o.kill_continued,
        o.kill_accounted,
        o.kill_stopped,
        o.cancel_stopped,
        o.cancel_accounted,
        o.no_fixture_left,
    ];
    if proofs.iter().all(|proof| *proof) {
        return (Outcome::Pass, State::StreamRecoveryVerified);
    }
    (Outcome::Uncertain, State::Unverified)
}
