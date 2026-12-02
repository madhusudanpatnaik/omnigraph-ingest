use crate::inventory::Policy;
use serde::Deserialize;
use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub const CONFIG_ENV: &str = "OMNIGRAPH_INGEST_CONFIG";
const DEFAULT_CONFIG: &str = ".config/omnigraph-ingest/config.json";
const DEFAULT_REPORT_DIRECTORY: &str = ".local/state/omnigraph-ingest/reports";
const DEFAULT_READER_ACTOR: &str = "act-reader";
const DEFAULT_WRITER_ACTOR: &str = "act-agent";
const DEFAULT_OCR_LANGUAGES: &str = "eng";

static CONFIG: OnceLock<Config> = OnceLock::new();

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub target: String,
    pub graph: String,
    pub project_map: Option<PathBuf>,
    pub report_directory: Option<PathBuf>,
    #[serde(default = "default_reader_actor")]
    pub reader_actor: String,
    #[serde(default = "default_writer_actor")]
    pub writer_actor: String,
    #[serde(default = "default_ocr_languages")]
    pub ocr_languages: String,
    pub policy: Policy,
}

fn default_reader_actor() -> String {
    DEFAULT_READER_ACTOR.into()
}

fn default_writer_actor() -> String {
    DEFAULT_WRITER_ACTOR.into()
}

fn default_ocr_languages() -> String {
    DEFAULT_OCR_LANGUAGES.into()
}

impl Config {
    pub fn project_map(&self, home: &Path) -> Option<PathBuf> {
        self.project_map.as_ref().map(|path| home.join(path))
    }
    pub fn report_directory(&self, home: &Path) -> PathBuf {
        home.join(
            self.report_directory
                .as_deref()
                .unwrap_or(Path::new(DEFAULT_REPORT_DIRECTORY)),
        )
    }
}

/// Loads the configuration from `explicit`, `$OMNIGRAPH_INGEST_CONFIG` or
/// `~/.config/omnigraph-ingest/config.json`, in that order.
pub fn init(explicit: Option<PathBuf>, home: &Path) -> Result<(), String> {
    let path = explicit
        .or_else(|| env::var_os(CONFIG_ENV).map(PathBuf::from))
        .unwrap_or_else(|| home.join(DEFAULT_CONFIG));
    let bytes = fs::read(&path)
        .map_err(|error| format!("Cannot read configuration {}: {error}", path.display()))?;
    let config: Config = serde_json::from_slice(&bytes)
        .map_err(|error| format!("Invalid configuration {}: {error}", path.display()))?;
    if config.policy.roots.is_empty() {
        return Err(format!("{}: policy.roots is empty", path.display()));
    }
    CONFIG
        .set(config)
        .map_err(|_| "configuration already loaded".to_string())
}

#[cfg(not(test))]
pub fn get() -> &'static Config {
    CONFIG.get().expect("configuration loaded before use")
}

#[cfg(test)]
pub fn get() -> &'static Config {
    CONFIG.get_or_init(|| {
        serde_json::from_str(include_str!("../tests/fixtures/config.json"))
            .expect("valid test configuration")
    })
}
