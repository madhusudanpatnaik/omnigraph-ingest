use crate::{
    check::{Source, check_manifest},
    manifest::Manifest,
    policy::Policy,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
};

/// Reads every imported source with its project, as the comparison expects.
pub const SOURCE_QUERY: &str = r#"query freshness_sources() {
  match { $p: Project $s: Source $s sourceFor $p }
  return { $p.slug as project, $s.slug as source, $s.uri as uri,
           $s.contentHash as content_hash, $s.capturedAt as captured_at,
           $s.goneSince as gone_since, $s.bytes as bytes }
}"#;
const COVERAGE: &str = "Physical file manifest from the workstation. Existing archive members follow their enclosing file hash; archives are not re-extracted. Content claims and previously missed archive members are not verified.";

#[derive(Deserialize)]
pub struct Snapshot {
    pub rows: Vec<Source>,
    pub graph_commit_id: String,
}

/// Builds the freshness report. A manifest or graph read that failed makes the
/// report `unverified`, never `current`.
pub fn build(
    manifest: Result<Manifest, String>,
    snapshot: impl FnOnce() -> Result<Snapshot, String>,
    policy: &Policy,
    project: Option<&str>,
    max_age_hours: u64,
    now: u64,
) -> Result<Value, String> {
    let manifest = match manifest.and_then(|manifest| {
        manifest.validate(policy, now, max_age_hours)?;
        Ok(manifest)
    }) {
        Err(reason) => {
            return Ok(
                json!({"checked_at_unix_ms":now,"status":"unverified","manifest_status":"missing_invalid_or_overdue","reason":reason,"projects":{}}),
            );
        }
        Ok(manifest) => manifest,
    };
    if let Some(selected) = project
        && !manifest
            .projects
            .rules
            .iter()
            .any(|rule| rule.slug == selected)
    {
        return Err(format!(
            "project {selected} has no reviewed inventory mapping"
        ));
    }
    Ok(match snapshot() {
        Err(error) => {
            json!({"checked_at_unix_ms":now,"status":"unverified","manifest_status":"current","reason":error,"projects":{}})
        }
        Ok(snapshot) => {
            let report = check_manifest(snapshot.rows, &manifest, policy, project);
            json!({"checked_at_unix_ms":now,"manifest_started_at_unix_ms":manifest.scan_started_at_unix_ms,"manifest_finished_at_unix_ms":manifest.scan_finished_at_unix_ms,"manifest_status":"current","graph_commit_id":snapshot.graph_commit_id,
                "coverage":COVERAGE,
                "status":report.status,"projects":report.projects,"sources":report.sources,"unindexed_files":report.unindexed_files,"inventory":report.inventory})
        }
    })
}

/// 0 current, 1 changes found, 2 unverified.
pub fn exit_code(report: &Value) -> u8 {
    match report["status"].as_str() {
        Some("current") => 0,
        Some("stale") => 1,
        _ => 2,
    }
}

/// Writes a new owner-only JSON file and refuses to replace an existing one.
pub fn save_new(path: &Path, document: &Value) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(parent)?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    serde_json::to_writer_pretty(&mut file, document)?;
    file.write_all(b"\n")?;
    Ok(())
}
