use std::{collections::BTreeSet, env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=MDEDITOR_RELEASE");
    println!("cargo:rerun-if-env-changed=GITHUB_REF");
    emit_git_reruns();

    let version = env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION missing");
    let tag = format!("v{version}");
    let release = if is_release_build(&tag) { "1" } else { "0" };
    println!("cargo:rustc-env=MDVIEW_BUILD_RELEASE={release}");

    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=packaging/windows/mdview.rc");
        println!("cargo:rerun-if-changed=assets/icon.ico");
        embed_resource::compile("packaging/windows/mdview.rc", embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }
}

fn is_release_build(tag: &str) -> bool {
    if let Ok(flag) = env::var("MDEDITOR_RELEASE") {
        return matches!(flag.as_str(), "1" | "true" | "TRUE");
    }
    if env::var("PROFILE").as_deref() != Ok("release") {
        return false;
    }
    if env::var("GITHUB_REF").as_deref() == Ok(format!("refs/tags/{tag}").as_str()) {
        return true;
    }
    if !git_exact_tag(tag) {
        return false;
    }
    emit_worktree_reruns();
    git_worktree_clean()
}

fn git_exact_tag(tag: &str) -> bool {
    Command::new("git")
        .args(["tag", "--points-at", "HEAD"])
        .output()
        .is_ok_and(|out| {
            out.status.success()
                && String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .any(|line| line.trim() == tag)
        })
}

fn git_worktree_clean() -> bool {
    Command::new("git")
        .args(["status", "--porcelain", "--untracked-files=no"])
        .output()
        .is_ok_and(|out| out.status.success() && out.stdout.is_empty())
}

fn emit_git_reruns() {
    for rel in ["HEAD", "packed-refs", "refs/tags"] {
        if let Some(path) = git_path(rel)
            && path.exists()
        {
            println!("cargo:rerun-if-changed={}", path.display());
            if rel == "HEAD"
                && let Ok(head) = std::fs::read_to_string(&path)
                && let Some(sym) = head.trim().strip_prefix("ref: ")
                && let Some(target) = git_path(sym)
                && target.exists()
            {
                println!("cargo:rerun-if-changed={}", target.display());
            }
        }
    }
}

fn emit_worktree_reruns() {
    if let Some(index) = git_path("index")
        && index.exists()
    {
        println!("cargo:rerun-if-changed={}", index.display());
    }
    let Some(root) = git_toplevel() else {
        return;
    };
    let Ok(out) = Command::new("git")
        .args(["ls-files", "-v", "-z"])
        .current_dir(&root)
        .output()
    else {
        return;
    };
    if !out.status.success() {
        return;
    }
    let mut missing_dirs = BTreeSet::new();
    for entry in out.stdout.split(|&b| b == 0) {
        if entry.len() < 3 || entry[1] != b' ' {
            continue;
        }
        // Skip sparse-checkout (`S`/`s`) and assume-unchanged (`h`) entries:
        // `git status` ignores them, and watching absent paths forces Cargo to
        // rerun the build script on every invocation.
        if matches!(entry[0], b'S' | b's' | b'h') {
            continue;
        }
        let Ok(rel) = std::str::from_utf8(&entry[2..]) else {
            continue;
        };
        if rel.contains(['\n', '\r']) {
            continue;
        }
        let full = root.join(rel);
        if full.exists() {
            println!("cargo:rerun-if-changed={}", full.display());
        } else {
            let mut dir = full.parent();
            while let Some(d) = dir {
                if d.exists() {
                    missing_dirs.insert(d.to_path_buf());
                    break;
                }
                dir = d.parent();
            }
        }
    }
    for dir in missing_dirs {
        println!("cargo:rerun-if-changed={}", dir.display());
    }
}

fn git_toplevel() -> Option<PathBuf> {
    let out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(PathBuf::from(
        String::from_utf8_lossy(&out.stdout).trim_end_matches(['\r', '\n']),
    ))
}

fn git_path(rel: &str) -> Option<PathBuf> {
    let out = Command::new("git")
        .args(["rev-parse", "--git-path", rel])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(PathBuf::from(
        String::from_utf8_lossy(&out.stdout).trim_end_matches(['\r', '\n']),
    ))
}
