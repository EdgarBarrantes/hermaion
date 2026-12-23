//! The extensions folder: what is in it, and what Hermaion puts there.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};

pub const GUIDE: &str = include_str!("../../extensions/GUIDE.md");
const MAX_NAME: usize = 32;
/// Read of a file for its description.
const START_OF_FILE: u64 = 4096;

#[derive(RustEmbed)]
#[folder = "extensions"]
struct Embedded;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[serde(rename = "javascript")]
    JavaScript,
    Python,
    /// A program that speaks the protocol itself.
    Other,
}

/// When and how large the files of an extension are: a change means it was saved.
pub type Stamp = Vec<(PathBuf, Option<SystemTime>, u64)>;

#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub name: String,
    pub file: PathBuf,
    pub language: Language,
    pub description: String,
    pub stamp: Stamp,
}

fn language(path: &Path) -> Option<Language> {
    match path.extension().and_then(|e| e.to_str()) {
        Some("mjs" | "js" | "ts" | "mts") => Some(Language::JavaScript),
        Some("py") => Some(Language::Python),
        Some("md" | "txt" | "json") => None,
        _ => {
            let meta = path.metadata().ok()?;
            (meta.is_file() && meta.permissions().mode() & 0o111 != 0).then_some(Language::Other)
        }
    }
}

pub fn good_name(name: &str) -> bool {
    (1..=MAX_NAME).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The extension in this file, or in this folder with a `main` file.
pub fn find(path: &Path) -> Option<Found> {
    let hidden = path.file_name()?.to_str()?.starts_with(['.', '_']);
    if hidden {
        return None;
    }
    if !path.is_dir() {
        return describe(path.file_stem()?.to_str()?, path, vec![path.into()]);
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(path)
        .ok()?
        .flatten()
        .map(|e| e.path())
        // Only code: an extension may keep data next to it.
        .filter(|p| language(p).is_some())
        .collect();
    files.sort();
    let main = files
        .iter()
        .find(|f| f.file_stem().is_some_and(|s| s == "main"))?
        .clone();
    describe(path.file_name()?.to_str()?, &main, files)
}

fn describe(name: &str, file: &Path, files: Vec<PathBuf>) -> Option<Found> {
    let language = language(file)?;
    let stamp = files
        .into_iter()
        .filter_map(|f| {
            let meta = f.metadata().ok()?;
            Some((f, meta.modified().ok(), meta.len()))
        })
        .collect();
    let mut start = Vec::new();
    std::fs::File::open(file)
        .ok()?
        .take(START_OF_FILE)
        .read_to_end(&mut start)
        .ok()?;
    let description = match language {
        Language::Other => String::new(),
        _ => first_comment(&String::from_utf8_lossy(&start)),
    };
    Some(Found {
        name: name.into(),
        file: file.into(),
        language,
        description,
        stamp,
    })
}

/// The first paragraph of the comment or docstring a file begins with.
fn first_comment(text: &str) -> String {
    let text = match text.strip_prefix("#!") {
        Some(rest) => rest.split_once('\n').map_or("", |r| r.1),
        None => text,
    }
    .trim_start();
    let block = [("\"\"\"", "\"\"\""), ("'''", "'''"), ("/*", "*/")]
        .into_iter()
        .find_map(|(open, close)| text.strip_prefix(open)?.split(close).next());
    let lines: Vec<&str> = match block {
        Some(inside) => inside.lines().collect(),
        None => text
            .lines()
            .take_while(|l| l.starts_with("//") || l.starts_with('#'))
            .collect(),
    };
    let words = lines
        .iter()
        .map(|l| l.trim().trim_start_matches(['/', '*', '#']).trim())
        .skip_while(|l| l.is_empty())
        .take_while(|l| !l.is_empty());
    let mut text = words.collect::<Vec<_>>().join(" ");
    if text.len() > 300 {
        text.truncate(text.floor_char_boundary(300));
        text.push('…');
    }
    text
}

/// Everything in the folder, by name. Of two with one name the first file counts.
pub fn scan(dir: &Path) -> Vec<Found> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    paths.sort();
    let mut found: Vec<Found> = paths.iter().filter_map(|p| find(p)).collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found.dedup_by(|b, a| a.name == b.name);
    found
}

fn make_dir(dir: &Path) -> Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("creating {}", dir.display()))
}

fn write(path: &Path, data: &[u8]) -> Result<()> {
    std::fs::write(path, data).with_context(|| format!("writing {}", path.display()))
}

/// The programs that run extensions. Returns their folder.
pub fn unpack_hosts(data_dir: &Path) -> Result<PathBuf> {
    let dir = data_dir.join("extension-host");
    make_dir(&dir)?;
    for name in ["host.mjs", "host.py"] {
        let file = Embedded::get(&format!("host/{name}")).context("an embedded file is missing")?;
        // Replaced in one step: another Hermaion may be starting an extension just now.
        let new = dir.join(format!("{name}.{}", std::process::id()));
        write(&new, &file.data)?;
        std::fs::rename(&new, dir.join(name))?;
    }
    Ok(dir)
}

/// The folder with the guide and, the first time, the examples.
pub fn prepare(data_dir: &Path) -> Result<PathBuf> {
    let dir = data_dir.join("extensions");
    let first = !dir.exists();
    make_dir(&dir)?;
    write(&dir.join("GUIDE.md"), GUIDE.as_bytes())?;
    if first {
        for name in Embedded::iter().filter(|n| n.starts_with("examples/")) {
            let file = Embedded::get(&name).context("an embedded file is missing")?;
            write(&dir.join(name.trim_start_matches("examples/")), &file.data)?;
        }
    }
    Ok(dir)
}

/// A new extension from the starter file. `idea` becomes its description.
pub fn create(dir: &Path, name: &str, language: Language, idea: &str) -> Result<PathBuf> {
    if !good_name(name) {
        bail!("a name has 1 to {MAX_NAME} letters, digits, - and _");
    }
    if scan(dir).iter().any(|f| f.name == name) {
        bail!("there is an extension named {name} already");
    }
    let end = match language {
        Language::JavaScript => "mjs",
        Language::Python => "py",
        Language::Other => bail!("there is a starter file for javascript and python only"),
    };
    let file = Embedded::get(&format!("templates/extension.{end}"))
        .context("an embedded file is missing")?;
    // One line that cannot end the comment it is in.
    let idea: String = idea
        .chars()
        .map(|c| {
            if c.is_control() || c == '\u{2028}' || c == '\u{2029}' {
                ' '
            } else {
                c
            }
        })
        .filter(|c| !matches!(c, '"' | '\\'))
        .take(300)
        .collect();
    let idea = match idea.trim() {
        "" => "Says what it sees. Change this line to say what yours does.",
        idea => idea,
    };
    let text = String::from_utf8_lossy(&file.data).replace("{idea}", idea);
    let path = dir.join(format!("{name}.{end}"));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

/// What to run for it.
pub fn command(found: &Found, hosts: &Path) -> Vec<OsString> {
    let file = found.file.clone().into_os_string();
    match found.language {
        Language::JavaScript => vec![
            "node".into(),
            "--no-warnings".into(),
            hosts.join("host.mjs").into(),
            file,
        ],
        Language::Python => vec!["python3".into(), hosts.join("host.py").into(), file],
        Language::Other => vec![file],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_description_is_the_first_comment() {
        for (text, want) in [
            (
                "// Finds keys.\n// And more.\n\nexport function x() {}",
                "Finds keys. And more.",
            ),
            (
                "#!/usr/bin/env python3\n\"\"\"One line.\"\"\"\nimport os",
                "One line.",
            ),
            ("\"\"\"\nTwo\nlines.\n\nMore.\n\"\"\"", "Two lines."),
            ("\"\"\"First\nsecond.\"\"\"\nimport os", "First second."),
            ("/**\n * Starred.\n */\nlet a;", "Starred."),
            ("# Hash.\nx = 1", "Hash."),
            ("import x from 'y';\n// not this", ""),
            ("", ""),
        ] {
            assert_eq!(first_comment(text), want, "{text:?}");
        }
    }

    #[test]
    fn an_idea_cannot_leave_its_comment() {
        let dir = tempfile::tempdir().unwrap();
        for (name, language) in [("a", Language::JavaScript), ("b", Language::Python)] {
            let idea = "find\nkeys\"\"\"\u{2028}import os\\";
            let path = create(dir.path(), name, language, idea).unwrap();
            let found = find(&path).unwrap();
            assert_eq!(found.description, "find keys import os");
            assert!(create(dir.path(), name, language, "").is_err());
        }
        assert!(create(dir.path(), "../x", Language::Python, "").is_err());
    }

    #[test]
    fn finds_files_and_folders_and_leaves_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let put = |name: &str| {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        };
        for name in [
            "one.mjs",
            "two/main.py",
            "two/helper.py",
            "two/data.json",
            "GUIDE.md",
            ".hidden.py",
            "three/other.py",
            "notes.txt",
            "plain",
        ] {
            put(name);
        }
        let found = scan(dir.path());
        let names: Vec<_> = found.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["one", "two"]);
        // Data written by the extension does not reload it; its code does.
        put("two/data.json");
        assert_eq!(found, scan(dir.path()));
        std::fs::write(dir.path().join("two/helper.py"), "changed").unwrap();
        assert_ne!(found, scan(dir.path()));
    }
}
