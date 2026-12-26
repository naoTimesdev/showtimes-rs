use std::process::Command;

fn main() {
    // Docker builds have no git history, they set this instead
    let commit = std::env::var("GIT_COMMIT").ok().or_else(|| {
        let output = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .output()
            .ok()
            .filter(|output| output.status.success())?;
        String::from_utf8(output.stdout).ok()
    });

    println!(
        "cargo:rustc-env=GIT_COMMIT={}",
        commit.as_deref().unwrap_or("unknown").trim()
    );
}
