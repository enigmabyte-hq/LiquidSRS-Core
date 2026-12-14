//! Finds the commit Core is built from, for `build.rs`, without running `git`: Laravel Cloud and
//! other build machines may not have it. Cargo keeps a `.git` folder in its checkout of a git
//! dependency, and crates.io packages carry `.cargo_vcs_info.json`.

use std::fs;
use std::path::{Path, PathBuf};

/// The commit of the source in `dir`, or "" when it can't be found, and the files to watch so a
/// new commit rebuilds.
pub fn commit_in(dir: &Path) -> (String, Vec<PathBuf>) {
    let vcs_info = dir.join(".cargo_vcs_info.json");
    if let Some(sha) = fs::read_to_string(&vcs_info).ok().and_then(|json| packaged_sha(&json)) {
        return (sha, vec![vcs_info]);
    }

    let Some(git_dir) = git_dir(dir) else {
        return (String::new(), Vec::new());
    };
    let head = git_dir.join("HEAD");
    let mut watched = vec![head.clone()];
    let Ok(head_text) = fs::read_to_string(&head) else {
        return (String::new(), watched);
    };
    let head_text = head_text.trim();

    let Some(reference) = head_text.strip_prefix("ref:").map(str::trim) else {
        return (sha(head_text).unwrap_or_default(), watched);
    };
    let loose = git_dir.join(reference);
    let packed = git_dir.join("packed-refs");
    watched.push(loose.clone());
    watched.push(packed.clone());

    let found = fs::read_to_string(&loose)
        .ok()
        .and_then(|text| sha(text.trim()))
        .or_else(|| {
            fs::read_to_string(&packed).ok().and_then(|text| {
                text.lines().find_map(|line| match line.split_once(' ') {
                    Some((sha_text, name)) if name.trim() == reference => sha(sha_text),
                    _ => None,
                })
            })
        });

    (found.unwrap_or_default(), watched)
}

/// The `.git` folder of `dir`, or the one a `.git` file points at, as in a worktree.
fn git_dir(dir: &Path) -> Option<PathBuf> {
    let dot_git = dir.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    let pointer = fs::read_to_string(&dot_git).ok()?;
    let target = pointer.trim().strip_prefix("gitdir:")?.trim();

    Some(dir.join(target))
}

fn packaged_sha(json: &str) -> Option<String> {
    let (_, after) = json.split_once("\"sha1\"")?;
    let (_, value) = after.split_once('"')?;
    let (value, _) = value.split_once('"')?;

    sha(value)
}

/// `text` when it is a full commit id, in lower case.
pub fn sha(text: &str) -> Option<String> {
    let text = text.trim();

    (text.len() == 40 && text.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| text.to_ascii_lowercase())
}
