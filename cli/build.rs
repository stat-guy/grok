fn main() {
    // Embed the short git commit hash so `grok update` can show a changelog
    // since the currently-running binary was built.
    let hash = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "unknown".to_string());

    println!("cargo:rustc-env=GROK_BUILD_COMMIT={hash}");
    // Re-run whenever HEAD moves (commit, checkout, merge, etc.)
    println!("cargo:rerun-if-changed=../.git/HEAD");
    println!("cargo:rerun-if-changed=../.git/refs");
}
