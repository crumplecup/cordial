//! Record the features of the executable that actually produced a profile, and a fingerprint of the
//! analysis engine it carries.

use sha2::{Digest, Sha256};

/// A hash of the locked analysis engine, including the fork revisions.
fn engine_fingerprint() -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    hasher.update(std::fs::read("Cargo.lock")?);
    Ok(hasher
        .finalize()
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=Cargo.lock");
    println!(
        "cargo:rustc-env=CORDIAL_ENGINE_FINGERPRINT={}",
        engine_fingerprint()?
    );
    if let Ok(output) = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .output()
        && output.status.success()
    {
        println!(
            "cargo:rustc-env=CORDIAL_BUILD_REVISION={}",
            String::from_utf8_lossy(&output.stdout).trim()
        );
    }
    if let Ok(output) = std::process::Command::new("git")
        .args(["status", "--porcelain"])
        .output()
        && output.status.success()
    {
        println!(
            "cargo:rustc-env=CORDIAL_BUILD_DIRTY={}",
            !output.stdout.is_empty()
        );
    }
    let mut features: Vec<_> = std::env::vars()
        .filter_map(|(key, _)| key.strip_prefix("CARGO_FEATURE_").map(str::to_owned))
        .collect();
    features.sort();
    println!(
        "cargo:rustc-env=CORDIAL_BUILD_FEATURES={}",
        features.join(",")
    );
    Ok(())
}
