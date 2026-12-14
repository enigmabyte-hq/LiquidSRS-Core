#[path = "build/commit.rs"]
mod commit;

fn main() {
    println!("cargo::rerun-if-changed=database/migrations");
    println!("cargo::rerun-if-changed=database/schema");

    let dir = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let (sha, watched) = commit::commit_in(&dir);

    // A missing file would rerun the script on every build.
    for file in watched.iter().filter(|file| file.exists()) {
        println!("cargo::rerun-if-changed={}", file.display());
    }
    println!("cargo::rustc-env=LIQUIDSRS_COMMIT={sha}");
}
