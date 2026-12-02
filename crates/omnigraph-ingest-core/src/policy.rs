use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
#[cfg(any(test, feature = "scan"))]
use std::fs;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const DEFAULT_EXCLUDED_DIRECTORIES: &[&str] = &[
    "keyfiles",
    "node_modules",
    "build",
    "dist",
    "__pycache__",
    "venv",
    ".venv",
];
const DEFAULT_EXCLUDED_DIRECTORY_SUBSTRINGS: &[&str] = &["sandbox"];
const DEFAULT_EXCLUDED_SUFFIXES: &[&str] = &[".key", ".pem", ".p12", ".pfx", ".jks", ".kdbx"];
const DEFAULT_CREDENTIAL_NAMES: &[&str] = &["secret", "password", "credentials", "private_key"];

/// What to scan and what to skip. Omitted exclusion lists use the defaults
/// above; the fingerprint covers the effective lists, so writing a default out
/// explicitly does not change it.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub roots: Vec<String>,
    #[serde(default)]
    relocated_roots: Vec<Relocation>,
    #[serde(default = "default_excluded_directories")]
    excluded_directories: Vec<String>,
    #[serde(default = "default_excluded_directory_substrings")]
    excluded_directory_substrings: Vec<String>,
    #[serde(default = "default_excluded_suffixes")]
    excluded_suffixes: Vec<String>,
    #[serde(default = "default_credential_names")]
    credential_names: Vec<String>,
}

fn owned(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}
fn default_excluded_directories() -> Vec<String> {
    owned(DEFAULT_EXCLUDED_DIRECTORIES)
}
fn default_excluded_directory_substrings() -> Vec<String> {
    owned(DEFAULT_EXCLUDED_DIRECTORY_SUBSTRINGS)
}
fn default_excluded_suffixes() -> Vec<String> {
    owned(DEFAULT_EXCLUDED_SUFFIXES)
}
fn default_credential_names() -> Vec<String> {
    owned(DEFAULT_CREDENTIAL_NAMES)
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Relocation {
    from: String,
    to: String,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct ProjectMap {
    pub rules: Vec<ProjectRule>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct ProjectRule {
    pub prefix: PathBuf,
    pub slug: String,
    pub name: String,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct ScanError {
    pub path: PathBuf,
    pub reason: String,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub struct Inventory {
    pub files: Vec<PathBuf>,
    pub errors: Vec<ScanError>,
    pub symlinks: Vec<PathBuf>,
    pub excluded: BTreeMap<String, usize>,
}

impl Policy {
    pub fn relocate(&self, path: &Path, home: &Path) -> PathBuf {
        for rule in &self.relocated_roots {
            if let Ok(relative) = path.strip_prefix(home.join(&rule.from)) {
                return home.join(&rule.to).join(relative);
            }
        }
        path.to_owned()
    }

    pub fn fingerprint(&self) -> String {
        let policy = serde_json::to_vec(self).expect("serializable policy");
        crate::hex(&Sha256::digest(policy))
    }

    pub fn excludes_directory(&self, name: &str) -> bool {
        let folded = name.to_lowercase();
        self.excluded_directories.contains(&folded)
            || self
                .excluded_directory_substrings
                .iter()
                .any(|part| folded.contains(&part.to_lowercase()))
    }

    pub fn archive_member_allowed(&self, name: &str) -> bool {
        let normalized = name.replace('\\', "/");
        let parts: Vec<_> = normalized.split('/').collect();
        if normalized.starts_with('/')
            || parts.iter().any(|part| {
                *part == ".." || part.starts_with('.') || part.eq_ignore_ascii_case("__macosx")
            })
            || parts.first().is_some_and(|part| part.contains(':'))
        {
            return false;
        }
        if parts[..parts.len().saturating_sub(1)]
            .iter()
            .any(|part| self.excludes_directory(part))
        {
            return false;
        }
        let folded = normalized.to_lowercase();
        !self
            .credential_names
            .iter()
            .any(|part| folded.contains(part))
            && !self
                .excluded_suffixes
                .iter()
                .chain([".exe".to_owned(), ".dll".to_owned()].iter())
                .any(|suffix| folded.ends_with(suffix))
    }

    pub fn excludes_source(&self, uri: &str, home: &Path) -> bool {
        let Ok(url) = url::Url::parse(uri) else {
            return false;
        };
        if let Ok(path) = self.local_path(uri, home)
            && path.parent().is_some_and(|parent| {
                parent
                    .components()
                    .any(|part| self.excludes_directory(&part.as_os_str().to_string_lossy()))
            })
        {
            return true;
        }
        url.fragment().is_some_and(|fragment| {
            fragment
                .split('&')
                .filter_map(|part| part.strip_prefix("member="))
                .any(|member| {
                    url::Url::parse(&format!("file:///{member}"))
                        .ok()
                        .and_then(|member| member.to_file_path().ok())
                        .is_some_and(|path| {
                            path.parent().is_some_and(|parent| {
                                parent.components().any(|part| {
                                    self.excludes_directory(&part.as_os_str().to_string_lossy())
                                })
                            })
                        })
                })
        })
    }

    pub fn local_path(&self, uri: &str, home: &Path) -> Result<PathBuf, String> {
        let url = url::Url::parse(uri).map_err(|error| error.to_string())?;
        if url.query().is_some() {
            return Err("file reference contains a query".into());
        }
        let path = self.relocate(
            &url.to_file_path()
                .map_err(|_| "not a local file reference")?,
            home,
        );
        if self
            .roots
            .iter()
            .any(|root| path.starts_with(home.join(root)))
        {
            Ok(path)
        } else {
            Err("outside approved source roots".into())
        }
    }

    pub fn project<'a>(
        &self,
        path: &Path,
        projects: &'a ProjectMap,
        home: &Path,
    ) -> Option<&'a str> {
        self.project_rule(path, projects, home)
            .map(|rule| rule.slug.as_str())
    }

    pub fn project_rule<'a>(
        &self,
        path: &Path,
        projects: &'a ProjectMap,
        home: &Path,
    ) -> Option<&'a ProjectRule> {
        projects
            .rules
            .iter()
            .find(|rule| path.starts_with(self.relocate(&rule.prefix, home)))
    }

    #[cfg(any(test, feature = "scan"))]
    pub fn scan(&self, home: &Path) -> Inventory {
        let mut inventory = Inventory::default();
        for root in &self.roots {
            let root = home.join(root);
            self.walk(&root, &mut inventory);
        }
        inventory.files.sort();
        inventory
    }

    #[cfg(any(test, feature = "scan"))]
    fn walk(&self, directory: &Path, inventory: &mut Inventory) {
        let entries = match fs::symlink_metadata(directory).and_then(|meta| {
            if meta.is_dir() && !meta.file_type().is_symlink() {
                fs::read_dir(directory)
            } else {
                Err(std::io::Error::other(
                    "source directory is not a real directory",
                ))
            }
        }) {
            Ok(entries) => entries,
            Err(error) => {
                inventory.errors.push(ScanError {
                    path: directory.into(),
                    reason: error.to_string(),
                });
                return;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    inventory.errors.push(ScanError {
                        path: directory.into(),
                        reason: error.to_string(),
                    });
                    continue;
                }
            };
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_lowercase();
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(error) => {
                    inventory.errors.push(ScanError {
                        path,
                        reason: error.to_string(),
                    });
                    continue;
                }
            };
            if kind.is_symlink() {
                inventory.symlinks.push(path.clone());
            }
            let exclusion = if name.starts_with('.') || kind.is_symlink() {
                Some("hidden_or_symlink")
            } else if kind.is_dir() && self.excludes_directory(&name) {
                Some("excluded_directory")
            } else if !kind.is_dir()
                && (self.credential_names.iter().any(|part| name.contains(part))
                    || self
                        .excluded_suffixes
                        .iter()
                        .any(|suffix| name.ends_with(suffix)))
            {
                Some("credential_file")
            } else {
                None
            };
            if let Some(reason) = exclusion {
                *inventory.excluded.entry(reason.into()).or_default() += 1;
            } else if kind.is_dir() {
                self.walk(&path, inventory);
            } else if kind.is_file() {
                inventory.files.push(path);
            } else {
                inventory.errors.push(ScanError {
                    path,
                    reason: "not a regular file".into(),
                });
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn test_policy() -> Policy {
    serde_json::from_str(include_str!("test-policy.json")).expect("valid test policy")
}

#[cfg(test)]
mod default_tests {
    use super::*;

    #[test]
    fn omitted_lists_match_the_written_out_defaults_and_fingerprint() {
        let minimal: Policy = serde_json::from_str(r#"{"roots":["Company"]}"#).unwrap();
        let explicit: Policy = serde_json::from_value(serde_json::json!({
            "roots": ["Company"],
            "excluded_directories": DEFAULT_EXCLUDED_DIRECTORIES,
            "excluded_directory_substrings": DEFAULT_EXCLUDED_DIRECTORY_SUBSTRINGS,
            "excluded_suffixes": DEFAULT_EXCLUDED_SUFFIXES,
            "credential_names": DEFAULT_CREDENTIAL_NAMES,
        }))
        .unwrap();
        assert_eq!(minimal.fingerprint(), explicit.fingerprint());
        assert!(minimal.excludes_directory("node_modules"));
        assert!(minimal.excludes_directory("My-Sandbox"));
    }
}
