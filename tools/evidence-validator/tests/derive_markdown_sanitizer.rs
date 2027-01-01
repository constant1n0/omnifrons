//! `derive_markdown_sanitizer(MarkdownSanitizerObservations) -> (Outcome,
//! MarkdownSanitizerObservedState)`: the sole place a VP-S2 (sanitizer and
//! CSP-delivery binding) result exists. It takes no `Stage`: no VP-S2 leg
//! moves to the alpha. One file per concern, like the other
//! `tests/derive_*.rs` files.

use evidence_validator::derive::{
    MarkdownSanitizerObservations, MarkdownSanitizerObservedState, Outcome,
    derive_markdown_sanitizer,
};

type Mutator = fn(&mut MarkdownSanitizerObservations);

/// Every positive proof, and no contradiction.
fn all_proofs() -> MarkdownSanitizerObservations {
    MarkdownSanitizerObservations {
        identity_gated: true,
        library_recorded: true,
        corpus_identified: true,
        every_case_read: true,
        every_case_matched: true,
        original_text_shown: true,
        canary_read: true,
        requests_read: true,
        csp_policy_read: true,
        csp_mechanism_named: true,
        creations_read: true,
        styles_read: true,
        script_ran: false,
        corpus_request_made: false,
        forbidden_element: false,
        forbidden_element_created: false,
        html_sink_used: false,
        unlisted_element: false,
        content_attribute: false,
        text_hidden_or_altered: false,
        removed_address_shown: false,
        raw_html_missing: false,
        raw_html_altered: false,
        raw_html_outside_code: false,
        words_lost: false,
        message_count_differs: false,
        structure_differs: false,
        original_text_differs: false,
    }
}

/// Every positive proof, each removed on its own.
const PROOFS: [Mutator; 12] = [
    |o| o.identity_gated = false,
    |o| o.library_recorded = false,
    |o| o.corpus_identified = false,
    |o| o.every_case_read = false,
    |o| o.every_case_matched = false,
    |o| o.original_text_shown = false,
    |o| o.canary_read = false,
    |o| o.requests_read = false,
    |o| o.csp_policy_read = false,
    |o| o.csp_mechanism_named = false,
    |o| o.creations_read = false,
    |o| o.styles_read = false,
];

/// Each contradiction with the state it fails with, in the documented order.
const CONTRADICTIONS: [(Mutator, MarkdownSanitizerObservedState); 16] = [
    (
        |o| o.script_ran = true,
        MarkdownSanitizerObservedState::ScriptRan,
    ),
    (
        |o| o.corpus_request_made = true,
        MarkdownSanitizerObservedState::CorpusRequestMade,
    ),
    (
        |o| o.forbidden_element = true,
        MarkdownSanitizerObservedState::ForbiddenElement,
    ),
    (
        |o| o.forbidden_element_created = true,
        MarkdownSanitizerObservedState::ForbiddenElementCreated,
    ),
    (
        |o| o.html_sink_used = true,
        MarkdownSanitizerObservedState::HtmlSinkUsed,
    ),
    (
        |o| o.unlisted_element = true,
        MarkdownSanitizerObservedState::UnlistedElement,
    ),
    (
        |o| o.content_attribute = true,
        MarkdownSanitizerObservedState::ContentAttribute,
    ),
    (
        |o| o.text_hidden_or_altered = true,
        MarkdownSanitizerObservedState::TextHiddenOrAltered,
    ),
    (
        |o| o.removed_address_shown = true,
        MarkdownSanitizerObservedState::RemovedAddressShown,
    ),
    (
        |o| o.raw_html_missing = true,
        MarkdownSanitizerObservedState::RawHtmlMissing,
    ),
    (
        |o| o.raw_html_altered = true,
        MarkdownSanitizerObservedState::RawHtmlAltered,
    ),
    (
        |o| o.raw_html_outside_code = true,
        MarkdownSanitizerObservedState::RawHtmlOutsideCode,
    ),
    (
        |o| o.words_lost = true,
        MarkdownSanitizerObservedState::WordsLost,
    ),
    (
        |o| o.message_count_differs = true,
        MarkdownSanitizerObservedState::MessageCountDiffers,
    ),
    (
        |o| o.structure_differs = true,
        MarkdownSanitizerObservedState::StructureDiffers,
    ),
    (
        |o| o.original_text_differs = true,
        MarkdownSanitizerObservedState::OriginalTextDiffers,
    ),
];

/// Clears each contradiction, in the same order as [`CONTRADICTIONS`].
const CLEAR: [Mutator; 16] = [
    |o| o.script_ran = false,
    |o| o.corpus_request_made = false,
    |o| o.forbidden_element = false,
    |o| o.forbidden_element_created = false,
    |o| o.html_sink_used = false,
    |o| o.unlisted_element = false,
    |o| o.content_attribute = false,
    |o| o.text_hidden_or_altered = false,
    |o| o.removed_address_shown = false,
    |o| o.raw_html_missing = false,
    |o| o.raw_html_altered = false,
    |o| o.raw_html_outside_code = false,
    |o| o.words_lost = false,
    |o| o.message_count_differs = false,
    |o| o.structure_differs = false,
    |o| o.original_text_differs = false,
];

fn uncertain() -> (Outcome, MarkdownSanitizerObservedState) {
    (
        Outcome::Uncertain,
        MarkdownSanitizerObservedState::Unverified,
    )
}

fn fail(state: MarkdownSanitizerObservedState) -> (Outcome, MarkdownSanitizerObservedState) {
    (Outcome::Fail, state)
}

fn pass() -> (Outcome, MarkdownSanitizerObservedState) {
    (
        Outcome::Pass,
        MarkdownSanitizerObservedState::SanitizerVerified,
    )
}

#[test]
fn every_positive_proof_yields_pass_and_sanitizer_verified() {
    assert_eq!(derive_markdown_sanitizer(all_proofs()), pass());
}

#[test]
fn the_default_observations_prove_nothing() {
    assert_eq!(
        derive_markdown_sanitizer(MarkdownSanitizerObservations::default()),
        uncertain()
    );
}

#[test]
fn without_any_single_proof_the_row_is_uncertain_never_pass() {
    for (index, mutate) in PROOFS.into_iter().enumerate() {
        let mut observations = all_proofs();
        mutate(&mut observations);
        assert_eq!(
            derive_markdown_sanitizer(observations),
            uncertain(),
            "proof {index} missing must leave the row uncertain"
        );
    }
}

#[test]
fn each_demonstrated_contradiction_fails_with_its_own_state() {
    for (mutate, state) in CONTRADICTIONS {
        let mut observations = all_proofs();
        mutate(&mut observations);
        assert_eq!(derive_markdown_sanitizer(observations), fail(state));
    }
}

#[test]
fn every_state_is_distinct() {
    let mut states: Vec<String> = CONTRADICTIONS
        .iter()
        .map(|(_, state)| format!("{state:?}"))
        .collect();
    states.push(format!(
        "{:?}",
        MarkdownSanitizerObservedState::SanitizerVerified
    ));
    states.push(format!("{:?}", MarkdownSanitizerObservedState::Unverified));
    let count = states.len();
    states.sort();
    states.dedup();
    assert_eq!(states.len(), count);
}

#[test]
fn failures_are_checked_in_the_documented_order() {
    let mut remaining = all_proofs();
    for (set_one, _) in CONTRADICTIONS {
        set_one(&mut remaining);
    }
    for ((_, state), clear_one) in CONTRADICTIONS.into_iter().zip(CLEAR) {
        assert_eq!(derive_markdown_sanitizer(remaining), fail(state));
        clear_one(&mut remaining);
    }
    assert_eq!(derive_markdown_sanitizer(remaining), pass());
}

#[test]
fn each_later_contradiction_is_outranked_by_every_earlier_one() {
    for (later, (set_later, _)) in CONTRADICTIONS.iter().enumerate() {
        for (set_earlier, earlier_state) in &CONTRADICTIONS[..later] {
            let mut observations = all_proofs();
            set_later(&mut observations);
            set_earlier(&mut observations);
            assert_eq!(
                derive_markdown_sanitizer(observations),
                fail(*earlier_state)
            );
        }
    }
}

#[test]
fn a_contradiction_needs_no_sibling_proof() {
    // Each contradiction fails the row alone: nothing else was read, so an
    // unread sibling never hides it.
    for (mutate, state) in CONTRADICTIONS {
        let mut observations = MarkdownSanitizerObservations::default();
        mutate(&mut observations);
        assert_eq!(derive_markdown_sanitizer(observations), fail(state));
    }
}

#[test]
fn a_contradiction_outranks_any_missing_proof() {
    for (mutate, state) in CONTRADICTIONS {
        for remove in PROOFS {
            let mut observations = all_proofs();
            remove(&mut observations);
            mutate(&mut observations);
            assert_eq!(derive_markdown_sanitizer(observations), fail(state));
        }
    }
}

#[test]
fn every_case_matched_without_every_case_read_is_still_uncertain() {
    // The matched flag is a positive proof of its own, never inferred from
    // the absence of a contradiction, and neither stands in for the other.
    let observations = MarkdownSanitizerObservations {
        every_case_read: false,
        ..all_proofs()
    };
    assert_eq!(derive_markdown_sanitizer(observations), uncertain());
    let observations = MarkdownSanitizerObservations {
        every_case_matched: false,
        ..all_proofs()
    };
    assert_eq!(derive_markdown_sanitizer(observations), uncertain());
}

#[test]
fn each_raw_html_contradiction_is_its_own_state() {
    // Raw HTML missing, altered and shown outside a code element are three
    // demonstrated failures, none folded into another or into words_lost.
    let raw: [(Mutator, MarkdownSanitizerObservedState); 3] = [
        (
            |o| o.raw_html_missing = true,
            MarkdownSanitizerObservedState::RawHtmlMissing,
        ),
        (
            |o| o.raw_html_altered = true,
            MarkdownSanitizerObservedState::RawHtmlAltered,
        ),
        (
            |o| o.raw_html_outside_code = true,
            MarkdownSanitizerObservedState::RawHtmlOutsideCode,
        ),
    ];
    for (mutate, state) in raw {
        let mut observations = MarkdownSanitizerObservations {
            words_lost: true,
            structure_differs: true,
            ..all_proofs()
        };
        mutate(&mut observations);
        assert_eq!(derive_markdown_sanitizer(observations), fail(state));
    }
}

#[test]
fn a_creation_fact_fails_even_when_every_reading_of_the_transcript_matched() {
    // The record of creation saw a forbidden element tied to the transcript,
    // or an HTML sink used there or with corpus text: a demonstrated failure
    // of its own, whatever the readings show, and whether or not the record
    // could be read whole.
    let cases: [(Mutator, MarkdownSanitizerObservedState); 2] = [
        (
            |o| o.forbidden_element_created = true,
            MarkdownSanitizerObservedState::ForbiddenElementCreated,
        ),
        (
            |o| o.html_sink_used = true,
            MarkdownSanitizerObservedState::HtmlSinkUsed,
        ),
    ];
    for (mutate, state) in cases {
        let mut observations = all_proofs();
        mutate(&mut observations);
        assert_eq!(derive_markdown_sanitizer(observations), fail(state));
        observations.creations_read = false;
        assert_eq!(derive_markdown_sanitizer(observations), fail(state));
    }
}

#[test]
fn a_record_of_creation_or_styles_not_read_leaves_the_row_uncertain() {
    let removals: [Mutator; 2] = [|o| o.creations_read = false, |o| o.styles_read = false];
    for mutate in removals {
        let mut observations = all_proofs();
        mutate(&mut observations);
        assert_eq!(derive_markdown_sanitizer(observations), uncertain());
    }
}

#[test]
fn hidden_or_altered_text_fails_on_its_own() {
    let observations = MarkdownSanitizerObservations {
        text_hidden_or_altered: true,
        styles_read: false,
        ..MarkdownSanitizerObservations::default()
    };
    assert_eq!(
        derive_markdown_sanitizer(observations),
        fail(MarkdownSanitizerObservedState::TextHiddenOrAltered)
    );
}
