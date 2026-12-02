//! Source policy, manifest format and freshness comparison shared by the
//! `omnigraph-ingest` workstation tool and the `omnigraph-ingest-server`.
//! File-system scanning is only compiled with the `scan` feature.

pub mod check;
pub mod manifest;
pub mod policy;
pub mod report;

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
