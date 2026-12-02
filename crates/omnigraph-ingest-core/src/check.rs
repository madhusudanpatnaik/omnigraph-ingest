#[cfg(test)]
use crate::policy::ProjectMap;
use crate::{
    manifest::Manifest,
    policy::{Inventory, Policy},
};
use serde::{Deserialize, Serialize};
#[cfg(any(test, feature = "scan"))]
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
};
#[cfg(any(test, feature = "scan"))]
use std::{
    fs::{self, File},
    io::Read,
    path::Path,
};

#[cfg(any(test, feature = "scan"))]
const HASH_CHUNK_BYTES: usize = 1024 * 1024;
/// Key prefix of sources the importer created. Other sources were recorded by
/// hand (web pages, mails, conversations) and have no file to compare.
const IMPORTED_SOURCE_PREFIX: &str = "file:";

#[derive(Clone, Deserialize, Serialize)]
pub struct Source {
    pub project: String,
    pub source: String,
    pub uri: String,
    pub content_hash: Option<String>,
    pub captured_at: Option<String>,
    pub gone_since: Option<String>,
    pub bytes: Option<u64>,
}

#[derive(Serialize)]
pub struct Finding {
    pub project: String,
    pub state: String,
    pub path: Option<PathBuf>,
    pub source: Option<Source>,
    pub matching_sources: Vec<String>,
    pub reason: Option<String>,
}

impl Finding {
    fn new(project: &str, path: Option<PathBuf>, source: Option<Source>) -> Self {
        Self {
            project: project.into(),
            state: "unverified".into(),
            path,
            source,
            matching_sources: vec![],
            reason: None,
        }
    }
    fn state(mut self, state: &str) -> Self {
        self.state = state.into();
        self
    }
    fn error(mut self, reason: String) -> Self {
        self.reason = Some(reason);
        self
    }
}

#[derive(Default, Serialize)]
pub struct ProjectSummary {
    pub status: String,
    pub counts: BTreeMap<String, usize>,
}

#[derive(Serialize)]
pub struct Report {
    pub status: String,
    pub projects: BTreeMap<String, ProjectSummary>,
    pub sources: Vec<Finding>,
    pub unindexed_files: Vec<Finding>,
    pub inventory: Inventory,
}

#[cfg(any(test, feature = "scan"))]
pub fn hash_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|error| error.to_string())?;
    let before = file.metadata().map_err(|error| error.to_string())?;
    if !before.is_file() {
        return Err("not a regular file".into());
    }
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; HASH_CHUNK_BYTES];
    loop {
        let read = file.read(&mut buffer).map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let after = file.metadata().map_err(|error| error.to_string())?;
    let current = fs::metadata(path).map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let stamp = |m: &fs::Metadata| {
            (
                m.dev(),
                m.ino(),
                m.len(),
                m.mtime(),
                m.mtime_nsec(),
                m.ctime(),
                m.ctime_nsec(),
            )
        };
        if stamp(&before) != stamp(&after) || stamp(&after) != stamp(&current) {
            return Err("file changed during check".into());
        }
    }
    #[cfg(not(unix))]
    if before.len() != after.len() || before.modified().ok() != current.modified().ok() {
        return Err("file changed during check".into());
    }
    Ok(crate::hex(&hasher.finalize()))
}

#[cfg(any(test, feature = "scan"))]
pub fn checked_path(policy: &Policy, home: &Path, uri: &str) -> Result<PathBuf, String> {
    let path = policy.local_path(uri, home)?;
    let root = policy
        .folders
        .iter()
        .map(|root| home.join(root))
        .find(|root| path.starts_with(root))
        .expect("local path is scoped");
    if !root.is_dir() {
        return Err("source root unavailable".into());
    }
    if let Ok(canonical) = path.canonicalize()
        && !canonical.starts_with(root.canonicalize().map_err(|error| error.to_string())?)
    {
        return Err("symlink leaves source root".into());
    }
    Ok(path)
}

#[cfg(test)]
pub fn check(
    rows: Vec<Source>,
    projects: &ProjectMap,
    policy: &Policy,
    home: &Path,
    selected: Option<&str>,
) -> Report {
    let manifest = Manifest::capture(home, projects.clone(), policy);
    check_manifest(rows, &manifest, policy, selected)
}

pub fn check_manifest(
    rows: Vec<Source>,
    manifest: &Manifest,
    policy: &Policy,
    selected: Option<&str>,
) -> Report {
    let home = &manifest.home;
    let projects = &manifest.projects;
    let observations: HashMap<_, _> = manifest
        .files
        .iter()
        .map(|file| (&file.path, file))
        .collect();
    let mut latest: BTreeMap<(String, String), Source> = BTreeMap::new();
    for row in rows
        .into_iter()
        .filter(|row| row.source.starts_with(IMPORTED_SOURCE_PREFIX))
    {
        let key = (row.project.clone(), row.uri.clone());
        if latest
            .get(&key)
            .is_none_or(|old| row.captured_at > old.captured_at)
        {
            latest.insert(key, row);
        }
    }
    let mut physical = HashMap::new();
    for source in latest.values().filter(|row| !row.uri.contains('#')) {
        physical.insert((source.project.clone(), source.uri.clone()), source);
    }
    let mut containers = HashMap::<&str, &Source>::new();
    for row in physical.values() {
        if containers
            .get(row.uri.as_str())
            .is_none_or(|old| row.captured_at > old.captured_at)
        {
            containers.insert(&row.uri, row);
        }
    }
    let mut sources = vec![];
    for row in latest
        .values()
        .filter(|row| selected.is_none_or(|project| row.project == project))
    {
        let mut finding = Finding::new(&row.project, None, Some(row.clone()));
        if policy.excludes_source(&row.uri, home) {
            sources.push(finding.state("excluded"));
            continue;
        }
        let result = (|| -> Result<String, String> {
            let path = policy.local_path(&row.uri, home)?;
            finding.path = Some(path.clone());
            if let Some(error) = manifest
                .inventory
                .errors
                .iter()
                .find(|error| path.starts_with(&error.path))
            {
                return Err(format!("workstation scan incomplete: {}", error.reason));
            }
            if manifest
                .inventory
                .symlinks
                .iter()
                .any(|link| path.starts_with(link))
            {
                return Err("workstation source path is a symlink".into());
            }
            let observed = observations.get(&path);
            if row.gone_since.is_some() {
                return Ok(if observed.is_some() {
                    "returned"
                } else {
                    "known_gone"
                }
                .into());
            }
            let Some(observed) = observed else {
                return Ok("missing".into());
            };
            if let Some(error) = &observed.error {
                return Err(error.clone());
            }
            let member = row.uri.contains('#');
            let baseline = if member {
                containers
                    .get(row.uri.split('#').next().unwrap())
                    .copied()
                    .ok_or("no enclosing file reference")?
            } else {
                row
            };
            let expected = baseline
                .content_hash
                .as_ref()
                .ok_or("no saved content hash")?;
            let actual = observed
                .content_hash
                .as_ref()
                .ok_or("workstation file has no hash")?;
            Ok(match (actual == expected, member) {
                (true, false) => "unchanged",
                (true, true) => "container_unchanged",
                (false, false) => "changed",
                (false, true) => "container_changed",
            }
            .into())
        })();
        match result {
            Ok(state) => finding.state = state,
            Err(reason) => finding.reason = Some(reason),
        }
        sources.push(finding);
    }
    let mut indexed_paths = HashMap::<PathBuf, Vec<&Source>>::new();
    for row in physical.values() {
        if let Ok(path) = policy.local_path(&row.uri, home) {
            indexed_paths.entry(path).or_default().push(row);
        }
    }
    let inventory = manifest.inventory.clone();
    let mut unindexed = vec![];
    for path in &inventory.files {
        let project = policy.project(path, projects, home);
        if selected.is_some_and(|selected| project != Some(selected)) {
            continue;
        }
        let project = project.unwrap_or("unassigned");
        let finding = Finding::new(project, Some(path.clone()), None);
        let indexed = indexed_paths
            .get(path)
            .map(Vec::as_slice)
            .unwrap_or_default();
        if indexed.iter().any(|row| row.project == project) {
            continue;
        }
        if !indexed.is_empty() {
            unindexed.push(finding.state("project_mismatch"));
            continue;
        }
        if project == "unassigned" {
            unindexed.push(finding.error("no reviewed project mapping".into()));
            continue;
        }
        let observed = observations[path];
        if let Some(error) = &observed.error {
            unindexed.push(finding.error(error.clone()));
            continue;
        }
        let candidates = sources
            .iter()
            .filter(|item| item.state == "missing")
            .filter_map(|item| item.source.as_ref())
            .filter(|source| source.bytes.is_some() && source.bytes == observed.bytes)
            .collect::<Vec<_>>();
        let mut finding = finding.state("new");
        if let Some(digest) = &observed.content_hash {
            finding.matching_sources = candidates
                .iter()
                .filter(|source| source.content_hash.as_ref() == Some(digest))
                .map(|source| source.source.clone())
                .collect();
            if !finding.matching_sources.is_empty() {
                finding.state = "moved".into();
            }
        }
        unindexed.push(finding);
    }
    let mut summary = BTreeMap::<String, ProjectSummary>::new();
    for finding in sources.iter().chain(&unindexed) {
        *summary
            .entry(finding.project.clone())
            .or_default()
            .counts
            .entry(finding.state.clone())
            .or_default() += 1;
    }
    if let Some(project) = selected {
        summary.entry(project.into()).or_default();
    }
    for value in summary.values_mut() {
        value.status = if value.counts.keys().any(|state| {
            matches!(
                state.as_str(),
                "new"
                    | "moved"
                    | "changed"
                    | "missing"
                    | "container_changed"
                    | "returned"
                    | "project_mismatch"
            )
        }) {
            "stale"
        } else if value.counts.is_empty() || value.counts.contains_key("unverified") {
            "unverified"
        } else {
            "current"
        }
        .into();
    }
    let status = if !inventory.errors.is_empty() {
        "unverified"
    } else if summary.values().any(|p| p.status == "stale") {
        "stale"
    } else if summary.is_empty() || summary.values().any(|p| p.status == "unverified") {
        "unverified"
    } else {
        "current"
    };
    Report {
        status: status.into(),
        projects: summary,
        sources,
        unindexed_files: unindexed,
        inventory,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::atomic::{AtomicU64, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Fixture {
        home: PathBuf,
        path: PathBuf,
        projects: ProjectMap,
    }
    impl Fixture {
        fn new() -> Self {
            let home = std::env::temp_dir().join(format!(
                "omnigraph-ingest-{}-{}",
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            for root in &crate::policy::test_policy().folders {
                fs::create_dir_all(home.join(root)).unwrap();
            }
            let path = home.join("Company/notes.txt");
            fs::write(&path, b"original").unwrap();
            let projects = serde_json::from_value(serde_json::json!({"rules": [
                {"prefix":home.join("Company"),"slug":"example","name":"Example"},
                {"prefix":home.join("Shared/Company"),"slug":"example","name":"Example"},
                {"prefix":home.join("Projects"),"slug":"other","name":"Other"}
            ]}))
            .unwrap();
            Self {
                home,
                path,
                projects,
            }
        }
        fn source(&self) -> Source {
            Source {
                project: "example".into(),
                source: "file:original".into(),
                uri: url::Url::from_file_path(&self.path).unwrap().into(),
                content_hash: Some(crate::hex(&Sha256::digest(b"original"))),
                captured_at: Some("2026-11-14T00:00:00".into()),
                gone_since: None,
                bytes: Some(8),
            }
        }
        fn check(&self, rows: Vec<Source>) -> Report {
            check(
                rows,
                &self.projects,
                &crate::policy::test_policy(),
                &self.home,
                None,
            )
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.home).unwrap();
        }
    }

    #[test]
    fn current_requires_both_directions_to_match() {
        let f = Fixture::new();
        let report = f.check(vec![f.source()]);
        assert_eq!(report.status, "current");
        assert!(report.unindexed_files.is_empty());
        fs::write(f.home.join("Company/new.txt"), b"new").unwrap();
        let report = f.check(vec![f.source()]);
        assert_eq!(report.status, "stale");
        assert_eq!(report.unindexed_files[0].state, "new");
    }
    #[test]
    fn same_length_content_changes_are_detected() {
        let f = Fixture::new();
        fs::write(&f.path, b"modified").unwrap();
        assert_eq!(f.check(vec![f.source()]).sources[0].state, "changed");
    }
    #[test]
    fn new_project_without_imported_sources_is_not_missed() {
        let f = Fixture::new();
        fs::write(f.home.join("Projects/new.txt"), b"new").unwrap();
        assert_eq!(f.check(vec![f.source()]).projects["other"].status, "stale");
    }
    #[test]
    fn renamed_file_is_identified_by_content_not_name() {
        let f = Fixture::new();
        fs::rename(&f.path, f.home.join("Company/moved.txt")).unwrap();
        let report = f.check(vec![f.source()]);
        assert_eq!(report.sources[0].state, "missing");
        assert_eq!(report.unindexed_files[0].state, "moved");
        assert_eq!(
            report.unindexed_files[0].matching_sources,
            ["file:original"]
        );
    }
    #[test]
    fn changed_and_renamed_file_is_new_not_assumed_identical() {
        let f = Fixture::new();
        fs::remove_file(&f.path).unwrap();
        fs::write(f.home.join("Company/moved.txt"), b"modified").unwrap();
        assert_eq!(f.check(vec![f.source()]).unindexed_files[0].state, "new");
    }
    #[test]
    fn inventory_exclusions_apply_to_new_files() {
        let f = Fixture::new();
        for name in ["node_modules", "sandbox_sportplugin", ".hidden"] {
            let directory = f.home.join("Company").join(name);
            fs::create_dir(&directory).unwrap();
            fs::write(directory.join("new.txt"), b"new").unwrap();
        }
        fs::write(f.home.join("Company/credentials.json"), b"private").unwrap();
        assert_eq!(f.check(vec![f.source()]).status, "current");
    }
    #[test]
    fn sandbox_folder_substrings_are_excluded_but_filenames_are_not() {
        let f = Fixture::new();
        let folder = f.home.join("Company/examples/MySaNdBoX-data/nested");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("generated.md"), b"demo").unwrap();
        fs::write(f.home.join("Company/sandbox.md"), b"real documentation").unwrap();
        let report = f.check(vec![f.source()]);
        assert_eq!(report.unindexed_files.len(), 1);
        assert_eq!(
            report.unindexed_files[0].path.as_deref(),
            Some(f.home.join("Company/sandbox.md").as_path())
        );
        let mut excluded = f.source();
        excluded.uri = url::Url::from_file_path(folder.join("gone.md"))
            .unwrap()
            .into();
        assert_eq!(f.check(vec![excluded]).sources[0].state, "excluded");
    }

    #[test]
    fn encoded_archive_sandbox_folders_are_excluded_but_member_filenames_are_not() {
        let f = Fixture::new();
        let mut member = f.source();
        member
            .uri
            .push_str("#member=Examples/My%20SANDBOX-data/note.md");
        assert_eq!(f.check(vec![member]).sources[0].state, "excluded");
        let mut member = f.source();
        member.uri.push_str("#member=docs/sandbox.md");
        assert_eq!(
            f.check(vec![f.source(), member]).sources[1].state,
            "container_unchanged"
        );
    }

    #[test]
    fn unknown_project_assignment_blocks_current_status() {
        let f = Fixture::new();
        let projects = ProjectMap { rules: vec![] };
        let report = check(
            vec![],
            &projects,
            &crate::policy::test_policy(),
            &f.home,
            None,
        );
        assert_eq!(report.status, "unverified");
        assert_eq!(report.unindexed_files[0].project, "unassigned");
    }
    #[test]
    fn selected_project_does_not_report_other_projects_new_files() {
        let f = Fixture::new();
        fs::write(f.home.join("Projects/new.txt"), b"new").unwrap();
        let report = check(
            vec![f.source()],
            &f.projects,
            &crate::policy::test_policy(),
            &f.home,
            Some("example"),
        );
        assert_eq!(report.status, "current");
    }
    #[test]
    fn wrong_project_links_are_reported() {
        let f = Fixture::new();
        let mut row = f.source();
        row.project = "wrong".into();
        assert_eq!(
            f.check(vec![row]).unindexed_files[0].state,
            "project_mismatch"
        );
    }
    #[test]
    fn unavailable_roots_are_not_treated_as_complete_empty_roots() {
        let f = Fixture::new();
        fs::remove_dir(f.home.join("Projects")).unwrap();
        let report = f.check(vec![f.source()]);
        assert_eq!(report.status, "unverified");
        assert_eq!(report.inventory.errors.len(), 1);
    }
    #[test]
    fn historical_missing_source_is_accounted_for() {
        let f = Fixture::new();
        let mut row = f.source();
        row.gone_since = Some("2026-11-20T00:00:00".into());
        fs::remove_file(&f.path).unwrap();
        let report = f.check(vec![row.clone()]);
        assert_eq!(report.sources[0].state, "known_gone");
        assert_eq!(report.status, "current");
        fs::write(&f.path, b"original").unwrap();
        assert_eq!(f.check(vec![row]).sources[0].state, "returned");
    }
    #[test]
    fn members_follow_container_and_need_container_baseline() {
        let f = Fixture::new();
        let mut member = f.source();
        member.uri.push_str("#member=nested.zip&member=note.txt");
        member.content_hash = Some("member hash".into());
        assert_eq!(
            f.check(vec![f.source(), member.clone()]).sources[1].state,
            "container_unchanged"
        );
        fs::write(&f.path, b"modified").unwrap();
        assert_eq!(
            f.check(vec![f.source(), member.clone()]).sources[1].state,
            "container_changed"
        );
        assert_eq!(f.check(vec![member]).sources[0].state, "unverified");
    }
    #[test]
    fn member_can_belong_to_a_different_project_than_its_container() {
        let f = Fixture::new();
        let mut container = f.source();
        container.project = "other".into();
        let mut member = f.source();
        member.uri.push_str("#member=note.txt");
        let report = check(
            vec![container, member],
            &f.projects,
            &crate::policy::test_policy(),
            &f.home,
            Some("example"),
        );
        assert_eq!(report.sources[0].state, "container_unchanged");
    }

    #[test]
    fn hand_recorded_sources_are_not_checked() {
        let f = Fixture::new();
        let mut web = f.source();
        web.source = "example:repository".into();
        web.uri = "https://example.com/repository".into();
        web.content_hash = None;
        let report = f.check(vec![f.source(), web]);
        assert_eq!(report.status, "current");
        assert_eq!(report.sources.len(), 1);
    }
    #[test]
    fn latest_capture_wins() {
        let f = Fixture::new();
        let mut older = f.source();
        older.captured_at = Some("2026-11-01T00:00:00".into());
        older.content_hash = Some("old".into());
        assert_eq!(f.check(vec![older, f.source()]).status, "current");
    }
    #[test]
    fn moved_document_root_uses_current_location_and_mapping() {
        let f = Fixture::new();
        let path = f.home.join("Shared/Company/note.txt");
        fs::rename(&f.path, &path).unwrap();
        let mut row = f.source();
        row.uri = url::Url::from_file_path(f.home.join("Documents/Shared/Company/note.txt"))
            .unwrap()
            .into();
        assert_eq!(f.check(vec![row]).status, "current");
    }
    #[test]
    fn no_saved_hash_is_unverified() {
        let f = Fixture::new();
        let mut row = f.source();
        row.content_hash = None;
        assert_eq!(f.check(vec![row]).status, "unverified");
    }
    #[cfg(unix)]
    #[test]
    fn symlinks_are_excluded_and_existing_links_cannot_escape_roots() {
        let f = Fixture::new();
        let outside = f.home.join("private.txt");
        fs::write(&outside, b"original").unwrap();
        fs::remove_file(&f.path).unwrap();
        std::os::unix::fs::symlink(&outside, &f.path).unwrap();
        let report = f.check(vec![f.source()]);
        assert_eq!(report.sources[0].state, "unverified");
        assert!(report.inventory.files.is_empty());
    }
}
