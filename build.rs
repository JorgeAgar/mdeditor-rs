use std::{env, path::PathBuf, process::Command};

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
    git_exact_tag(tag) && git_worktree_clean()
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

fn git_path(rel: &str) -> Option<PathBuf> {
    let out = Command::new("git")
        .args(["rev-parse", "--git-path", rel])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
}
