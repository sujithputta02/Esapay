use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=GIT_COMMIT_SHA");
    if let Ok(output) = Command::new("git").args(["rev-parse", "HEAD"]).output() {
        if output.status.success() {
            if let Ok(sha) = String::from_utf8(output.stdout) {
                let trimmed = sha.trim();
                if !trimmed.is_empty() {
                    println!("cargo:rustc-env=GIT_COMMIT_SHA={}", trimmed);
                }
            }
        }
    }
}
