use omnigraph_ingest_core::policy::{Policy, ProjectMap, ProjectRule};
use std::{fs, path::Path};

/// One project per top-level folder in each root, then one per root for files
/// directly inside it. Folders with the same name in different roots share a
/// project. An unreadable root gets no folder projects; the scan reports it.
pub fn derive(policy: &Policy, home: &Path) -> Result<ProjectMap, String> {
    let mut folders = vec![];
    let mut roots = vec![];
    for root in &policy.folders {
        let root = home.join(root);
        let mut names: Vec<_> = fs::read_dir(&root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| !name.starts_with('.') && !policy.excludes_folder(name))
            .collect();
        names.sort();
        for name in names {
            folders.push(rule(&root.join(&name), &name)?);
        }
        let name = root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| root.display().to_string());
        roots.push(rule(&root, &name)?);
    }
    folders.extend(roots);
    Ok(ProjectMap { rules: folders })
}

fn rule(prefix: &Path, name: &str) -> Result<ProjectRule, String> {
    let slug = slug(name);
    if slug.is_empty() {
        return Err(format!(
            "Cannot derive a project key from folder {}; write a project map instead",
            prefix.display()
        ));
    }
    Ok(ProjectRule {
        prefix: prefix.to_owned(),
        slug,
        name: name.to_owned(),
    })
}

fn slug(name: &str) -> String {
    let mut slug = String::new();
    for character in name.to_lowercase().chars() {
        if character.is_alphanumeric() {
            slug.push(character);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.trim_end_matches('-').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_are_lowercase_and_hyphenated() {
        assert_eq!(slug("My Project (2024)"), "my-project-2024");
        assert_eq!(slug("Über_Café"), "über-café");
        assert_eq!(slug("---"), "");
    }

    #[test]
    fn top_level_folders_become_projects_before_their_root() {
        let home = tempfile::tempdir().unwrap();
        let policy = crate::config::policy();
        for root in &policy.folders {
            fs::create_dir_all(home.path().join(root)).unwrap();
        }
        for folder in ["Website", "Shop", ".git", "node_modules", "Demo-Sandbox"] {
            fs::create_dir(home.path().join("Company").join(folder)).unwrap();
        }
        fs::write(home.path().join("Company/notes.md"), b"loose file").unwrap();
        fs::create_dir(home.path().join("Projects/Website")).unwrap();
        let map = derive(policy, home.path()).unwrap();
        let slugs: Vec<_> = map.rules.iter().map(|rule| rule.slug.as_str()).collect();
        assert_eq!(
            slugs,
            [
                "shop", "website", "website", "company", "company", "projects"
            ]
        );
        let notes = home.path().join("Company/notes.md");
        assert_eq!(policy.project(&notes, &map, home.path()), Some("company"));
        let page = home.path().join("Company/Website/index.html");
        assert_eq!(policy.project(&page, &map, home.path()), Some("website"));
    }

    #[test]
    fn missing_roots_still_get_their_root_project() {
        let home = tempfile::tempdir().unwrap();
        let map = derive(crate::config::policy(), home.path()).unwrap();
        let slugs: Vec<_> = map.rules.iter().map(|rule| rule.slug.as_str()).collect();
        assert_eq!(slugs, ["company", "company", "projects"]);
    }
}
