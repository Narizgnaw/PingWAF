use std::path::{Path, PathBuf};

use vergen::{Build, Emitter};
use vergen_git2::Git2;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let build = Build::all_build();
    let git2 = Git2::all_git();

    Emitter::default()
        // A source export or a crates.io tarball has no `.git`; vergen 10
        // then leaves VERGEN_GIT_* unset and `env!()` fails to compile.
        // Fall back to the idempotent placeholder instead; the binary shows
        // it as "unknown".
        .default_on_error()
        .add_instructions(&build)?
        .add_instructions(&git2)?
        .emit()?;

    // Without any `rerun-if-changed` cargo re-runs this script whenever *any*
    // file of the package changes; once we emit our own list, cargo switches to
    // "only these inputs". The git state files are what make the embedded
    // `VERGEN_GIT_SHA` track HEAD: a commit (or a reset/merge) rewrites HEAD
    // and the branch ref without touching a single source file, so an
    // incremental local build would otherwise keep the stale SHA from the
    // previous run. CI is unaffected (a fresh checkout always re-runs the
    // script), this only fixes `cargo build` in a working tree.
    //
    // Deliberately NOT listed: `.git/index` — plain `git status`/`git diff`
    // refresh it and would needlessly re-run the build script.
    for path in rerun_inputs() {
        println!("cargo:rerun-if-changed={}", path.display());
    }

    Ok(())
}

/// Every existing path whose change should re-run this build script.
fn rerun_inputs() -> Vec<PathBuf> {
    let manifest_dir = PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_else(|| ".".into()),
    );

    let mut inputs = Vec::new();
    for name in ["build.rs", "Cargo.toml", "Cargo.lock"] {
        push_if_exists(&mut inputs, manifest_dir.join(name));
    }
    // A workspace member keeps `Cargo.lock` in the workspace root.
    if let Some(parent) = manifest_dir.parent() {
        push_if_exists(&mut inputs, parent.join("Cargo.lock"));
    }

    for dir in git_dirs(&manifest_dir) {
        push_if_exists(&mut inputs, dir.join("HEAD"));
        push_if_exists(&mut inputs, dir.join("packed-refs"));
        push_if_exists(&mut inputs, dir.join("refs").join("heads"));
    }

    inputs
}

/// The git directories that hold the state able to move `HEAD`.
///
/// For a normal checkout this is just `.git`. For a linked worktree (or a
/// submodule) `.git` is a *file* containing `gitdir: <path>`; the per-worktree
/// directory holds `HEAD`, while the refs live in the common directory named by
/// its `commondir` file.
fn git_dirs(manifest_dir: &Path) -> Vec<PathBuf> {
    let dot_git = manifest_dir.join(".git");
    let mut dirs = Vec::new();

    if dot_git.is_dir() {
        dirs.push(dot_git);
    } else if dot_git.is_file() {
        // `.git` file: `gitdir: <path>` (path may be relative to the worktree).
        let Ok(contents) = std::fs::read_to_string(&dot_git) else {
            return dirs;
        };
        let Some(raw) = contents
            .lines()
            .find_map(|line| line.trim().strip_prefix("gitdir:"))
            .map(str::trim)
        else {
            return dirs;
        };
        let git_dir = resolve(manifest_dir, raw);
        push_if_exists(&mut dirs, git_dir.clone());

        // `commondir` is relative to the worktree git dir (usually `../..`).
        let Ok(common) = std::fs::read_to_string(git_dir.join("commondir"))
        else {
            return dirs;
        };
        let common_dir = resolve(&git_dir, common.trim());
        push_if_exists(&mut dirs, common_dir);
    }

    dirs
}

/// Resolve `path` against `base` unless it is already absolute.
fn resolve(base: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

fn push_if_exists(list: &mut Vec<PathBuf>, path: PathBuf) {
    if path.exists() && !list.contains(&path) {
        list.push(path);
    }
}
