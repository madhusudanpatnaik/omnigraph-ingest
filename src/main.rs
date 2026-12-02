mod check;
mod config;
mod inventory;
mod manifest;
mod pipeline;

use check::Source;
use inventory::{Policy, ProjectMap};
use manifest::{DEFAULT_MAX_AGE_HOURS, Manifest, now_ms};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};

const API_CONTRACT: &str = "0.14";
const HTTP_TIMEOUT_SECONDS: &str = "60";
const SOURCE_QUERY: &str = r#"query freshness_sources() {
  match { $p: Project $s: Source $s sourceFor $p }
  return { $p.slug as project, $s.slug as source, $s.uri as uri,
           $s.contentHash as content_hash, $s.capturedAt as captured_at,
           $s.goneSince as gone_since, $s.bytes as bytes }
}"#;
const HELP: &str = "Check source freshness and completeness without changing the graph.\n\nomnigraph-ingest scan [--projects MAP.json] --output MANIFEST.json\nomnigraph-ingest (--project KEY | --all) [--manifest MANIFEST.json] [--max-age-hours 36] [--projects MAP.json] [--target TARGET] [--output REPORT.json]\n\nPipeline commands: expand, extract, build, prepare, prune (use COMMAND --help).\nServer reads can use --endpoint HTTPS_URL --tokens-file FILE instead of a CLI target.\nEvery command accepts --config FILE (default: $OMNIGRAPH_INGEST_CONFIG, then ~/.config/omnigraph-ingest/config.json).\nExit codes: 0 current, 1 changes found, 2 incomplete verification or error.";

#[derive(Deserialize)]
struct Snapshot {
    rows: Vec<Source>,
    graph_commit_id: String,
}
struct Args {
    scan: bool,
    project: Option<String>,
    target: String,
    projects: Option<PathBuf>,
    output: Option<PathBuf>,
    manifest: Option<PathBuf>,
    max_age_hours: u64,
    endpoint: Option<String>,
    tokens_file: Option<PathBuf>,
}

fn parse(args: Vec<String>, home: &Path) -> Result<Option<Args>, String> {
    let config = config::get();
    let mut args = args.into_iter().peekable();
    let scan = args.peek().is_some_and(|arg| arg == "scan");
    if scan {
        args.next();
    }
    let mut result = Args {
        scan,
        project: None,
        target: config.target.clone(),
        projects: config.project_map(home),
        output: None,
        manifest: None,
        max_age_hours: DEFAULT_MAX_AGE_HOURS,
        endpoint: None,
        tokens_file: None,
    };
    let mut scope = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{HELP}");
                return Ok(None);
            }
            "--all" | "--project" => {
                if scope || scan {
                    return Err("choose exactly one of --project or --all for a comparison".into());
                }
                scope = true;
                if arg == "--project" {
                    result.project = Some(args.next().ok_or("--project needs a key")?);
                }
            }
            "--target" => result.target = args.next().ok_or("--target needs a value")?,
            "--projects" => {
                result.projects = Some(args.next().ok_or("--projects needs a path")?.into())
            }
            "--output" => result.output = Some(args.next().ok_or("--output needs a path")?.into()),
            "--manifest" => {
                result.manifest = Some(args.next().ok_or("--manifest needs a path")?.into())
            }
            "--max-age-hours" => {
                result.max_age_hours = args
                    .next()
                    .ok_or("--max-age-hours needs a value")?
                    .parse()
                    .map_err(|_| "invalid maximum age")?;
            }
            "--endpoint" => result.endpoint = Some(args.next().ok_or("--endpoint needs a URL")?),
            "--tokens-file" => {
                result.tokens_file = Some(args.next().ok_or("--tokens-file needs a path")?.into())
            }
            _ => return Err(format!("unknown argument: {arg}")),
        }
    }
    if scan
        && (result.output.is_none()
            || result.manifest.is_some()
            || result.endpoint.is_some()
            || result.tokens_file.is_some())
    {
        return Err("scan requires --output and does not read manifests or the database".into());
    }
    if !scan && !scope {
        return Err(HELP.into());
    }
    if result.max_age_hours == 0 {
        return Err("maximum manifest age must be positive".into());
    }
    if result.endpoint.is_some() != result.tokens_file.is_some() {
        return Err("--endpoint and --tokens-file must be supplied together".into());
    }
    Ok(Some(result))
}

fn read_snapshot(args: &Args) -> Result<Snapshot, Box<dyn std::error::Error>> {
    let response = if let Some(endpoint) = &args.endpoint {
        let mut endpoint = url::Url::parse(endpoint)?;
        if endpoint.scheme() != "https"
            || endpoint.host_str().is_none()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
        {
            return Err(
                "server endpoint must be an HTTPS origin without credentials or query".into(),
            );
        }
        let config = config::get();
        endpoint.set_path(&format!("/graphs/{}/query", config.graph));
        let tokens: Value = serde_json::from_slice(&fs::read(args.tokens_file.as_ref().unwrap())?)?;
        let token = tokens[config.reader_actor.as_str()]
            .as_str()
            .ok_or("reader credential is missing")?;
        let mut child = Command::new("curl")
            .args([
                "--silent",
                "--show-error",
                "--fail-with-body",
                "--max-time",
                HTTP_TIMEOUT_SECONDS,
                "--config",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let body = json!({"query": SOURCE_QUERY,"branch":"main"}).to_string();
        let config = format!(
            "url = {}\nrequest = POST\nheader = {}\nheader = {}\nheader = {}\ndata = {}\n",
            serde_json::to_string(endpoint.as_str())?,
            serde_json::to_string(&format!("Authorization: Bearer {token}"))?,
            serde_json::to_string(&format!("Omnigraph-Http-Api: {API_CONTRACT}"))?,
            serde_json::to_string("Content-Type: application/json")?,
            serde_json::to_string(&body)?
        );
        child
            .stdin
            .take()
            .ok_or("cannot open HTTP input")?
            .write_all(config.as_bytes())?;
        child.wait_with_output()?
    } else {
        Command::new("omnigraph")
            .args([
                "query",
                "--target",
                &args.target,
                "--graph",
                &config::get().graph,
                "--branch",
                "main",
                "-e",
                SOURCE_QUERY,
                "--format",
                "json",
            ])
            .output()?
    };
    if !response.status.success() {
        return Err(format!(
            "graph read failed: {}",
            String::from_utf8_lossy(&response.stderr)
        )
        .into());
    }
    Ok(serde_json::from_slice(&response.stdout)?)
}

fn save(path: &Path, document: &Value) -> Result<(), Box<dyn std::error::Error>> {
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

fn capture(
    args: &Args,
    home: &Path,
    policy: &Policy,
) -> Result<Manifest, Box<dyn std::error::Error>> {
    let path = args
        .projects
        .as_ref()
        .ok_or("No project map: pass --projects or set project_map in the configuration")?;
    let projects: ProjectMap = serde_json::from_slice(&fs::read(path).map_err(|error| {
        format!(
            "Cannot read reviewed project map {}: {error}",
            path.display()
        )
    })?)?;
    Ok(Manifest::capture(home, projects, policy))
}

fn split_config(args: Vec<String>) -> Result<(Option<PathBuf>, Vec<String>), String> {
    let mut config = None;
    let mut rest = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "--config" {
            if config.is_some() {
                return Err("duplicate --config".into());
            }
            config = Some(args.next().ok_or("--config needs a path")?.into());
        } else {
            rest.push(arg);
        }
    }
    Ok((config, rest))
}

fn run() -> Result<u8, Box<dyn std::error::Error>> {
    let (config_path, args) = split_config(env::args().skip(1).collect())?;
    let help = args.iter().any(|arg| arg == "--help" || arg == "-h");
    let home = PathBuf::from(env::var("HOME")?);
    if !help {
        config::init(config_path, &home)?;
    }
    if let Some(result) = pipeline::dispatch(&args) {
        return result;
    }
    if help {
        println!("{HELP}");
        return Ok(0);
    }
    let Some(args) = parse(args, &home)? else {
        return Ok(0);
    };
    let policy = Policy::load();
    if args.scan {
        let manifest = capture(&args, &home, &policy)?;
        save(
            args.output.as_ref().unwrap(),
            &serde_json::to_value(&manifest)?,
        )?;
        println!(
            "{}",
            json!({"manifest":args.output,"files":manifest.files.len(),"scan_errors":manifest.inventory.errors.len()})
        );
        return Ok(0);
    }
    let manifest = if let Some(path) = &args.manifest {
        fs::read(path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| {
                serde_json::from_slice::<Manifest>(&bytes).map_err(|error| error.to_string())
            })
    } else {
        capture(&args, &home, &policy).map_err(|error| error.to_string())
    };
    let now = now_ms();
    let destination = args.output.clone().unwrap_or_else(|| {
        config::get()
            .report_directory(&home)
            .join(format!("{now}.json"))
    });
    let document = match manifest.and_then(|manifest| {
        manifest.validate(&policy, now, args.max_age_hours)?;
        Ok(manifest)
    }) {
        Err(reason) => {
            json!({"checked_at_unix_ms":now,"status":"unverified","manifest_status":"missing_invalid_or_overdue","reason":reason,"projects":{}})
        }
        Ok(manifest) => {
            if let Some(selected) = &args.project
                && !manifest
                    .projects
                    .rules
                    .iter()
                    .any(|rule| &rule.slug == selected)
            {
                return Err(format!("project {selected} has no reviewed inventory mapping").into());
            }
            match read_snapshot(&args) {
                Err(error) => {
                    json!({"checked_at_unix_ms":now,"status":"unverified","manifest_status":"current","reason":error.to_string(),"projects":{}})
                }
                Ok(snapshot) => {
                    let report = check::check_manifest(
                        snapshot.rows,
                        &manifest,
                        &policy,
                        args.project.as_deref(),
                    );
                    json!({"checked_at_unix_ms":now,"manifest_started_at_unix_ms":manifest.scan_started_at_unix_ms,"manifest_finished_at_unix_ms":manifest.scan_finished_at_unix_ms,"manifest_status":"current","graph_commit_id":snapshot.graph_commit_id,
                        "coverage":"Physical file manifest from the workstation. Existing archive members follow their enclosing file hash; archives are not re-extracted. Content claims and previously missed archive members are not verified.",
                        "status":report.status,"projects":report.projects,"sources":report.sources,"unindexed_files":report.unindexed_files,"inventory":report.inventory})
                }
            }
        }
    };
    save(&destination, &document)?;
    println!(
        "{}",
        json!({"status":document["status"],"projects":document["projects"],"report":destination})
    );
    Ok(match document["status"].as_str() {
        Some("current") => 0,
        Some("stale") => 1,
        _ => 2,
    })
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}
