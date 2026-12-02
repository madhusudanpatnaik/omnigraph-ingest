use omnigraph_ingest_core::report;
use serde_json::json;
use std::{
    io::{self, BufRead, Write},
    path::Path,
};

pub const USAGE: &str =
    "omnigraph-ingest init [--target TARGET] [--graph GRAPH] [--root FOLDER]...";

/// Writes a new configuration. Values not given as flags are asked for on
/// standard input. Never replaces an existing file.
pub fn init(args: &[String], config: &Path, home: &Path) -> Result<u8, Box<dyn std::error::Error>> {
    let (mut target, mut graph, mut roots) = (None, None, vec![]);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .cloned()
                .ok_or_else(|| format!("{arg} needs a value\nusage: {USAGE}"))
        };
        match arg.as_str() {
            "--target" => target = Some(value()?),
            "--graph" => graph = Some(value()?),
            "--root" => roots.push(value()?),
            _ => return Err(format!("unknown argument: {arg}\nusage: {USAGE}").into()),
        }
    }
    if config.exists() {
        return Err(format!("{} already exists; edit it instead", config.display()).into());
    }
    let mut input = io::stdin().lock();
    let target = match target {
        Some(target) => target,
        None => ask(
            &mut input,
            "Omnigraph CLI target (see `omnigraph target list`)",
        )?,
    };
    let graph = match graph {
        Some(graph) => graph,
        None => ask(&mut input, "Graph ID")?,
    };
    if roots.is_empty() {
        roots = ask(
            &mut input,
            "Folders to scan, relative to your home folder, separated by commas",
        )?
        .split(',')
        .map(str::trim)
        .filter(|root| !root.is_empty())
        .map(str::to_owned)
        .collect();
    }
    if roots.is_empty() {
        return Err("at least one folder to scan is needed".into());
    }
    let roots = roots
        .iter()
        .map(|root| relative_root(root, home))
        .collect::<Result<Vec<_>, _>>()?;
    let document = json!({
        "target": target,
        "graph": graph,
        "policy": {"folders": roots},
    });
    report::save_new(config, &document)?;
    println!(
        "{}",
        json!({"config":config,"folders":roots,"next":"omnigraph-ingest --all"})
    );
    Ok(0)
}

fn ask(input: &mut impl BufRead, question: &str) -> Result<String, Box<dyn std::error::Error>> {
    eprint!("{question}: ");
    io::stderr().flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 {
        return Err(format!("no answer for: {question}\nusage: {USAGE}").into());
    }
    let answer = answer.trim().to_owned();
    if answer.is_empty() {
        return Err(format!("no answer for: {question}").into());
    }
    Ok(answer)
}

/// Relative folders and `~/` start at the home folder, as in the config file.
/// Folders inside the home folder are stored relative to it, so the same
/// configuration works for another user name or machine.
fn relative_root(root: &str, home: &Path) -> Result<String, String> {
    let path = match root.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if root == "~" => home.to_owned(),
        None => home.join(root),
    };
    if !path.is_dir() {
        return Err(format!("{} is not a folder", path.display()));
    }
    Ok(match path.strip_prefix(home) {
        Ok(relative) if !relative.as_os_str().is_empty() => relative.to_string_lossy().into(),
        _ => path.to_string_lossy().into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_in_home_are_stored_relative_to_it() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("Documents/Company")).unwrap();
        let absolute = home.path().join("Documents/Company");
        assert_eq!(
            relative_root(absolute.to_str().unwrap(), home.path()).unwrap(),
            "Documents/Company"
        );
        assert_eq!(
            relative_root("~/Documents/Company", home.path()).unwrap(),
            "Documents/Company"
        );
        assert_eq!(
            relative_root("Documents/Company", home.path()).unwrap(),
            "Documents/Company"
        );
        assert!(relative_root("~/Missing", home.path()).is_err());
        let outside = tempfile::tempdir().unwrap();
        assert_eq!(
            relative_root(outside.path().to_str().unwrap(), home.path()).unwrap(),
            outside.path().to_string_lossy()
        );
    }
}
