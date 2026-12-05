//! The portable-work handoff's domain (workspace plane): identifiers, the
//! manifest, path classification, the preview and its approval binding,
//! the HTP-001-R1 state machine, the unsigned local envelope and the
//! remote URL policy. Pure shapes only -- nothing here touches Git or the
//! filesystem.

mod handoff {
    mod candidate;
    mod credential_scan;
    mod envelope;
    mod ids;
    mod manifest;
    mod remote;
    mod state;
    mod vector;
}
