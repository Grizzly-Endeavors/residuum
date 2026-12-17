fn main() {
    let is_release = std::env::var("PROFILE").as_deref() == Ok("release");

    configure_web_dist(is_release);
    configure_build_info(is_release);
}

fn configure_web_dist(is_release: bool) {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    assert!(
        !manifest_dir.is_empty(),
        "CARGO_MANIFEST_DIR must be set by Cargo"
    );
    let dist_dir = std::path::Path::new(&manifest_dir).join("web/dist");
    if dist_dir.join("index.html").exists() {
        println!("cargo:rustc-env=RESIDUUM_WEB_DIST={}", dist_dir.display());
        println!("cargo:rerun-if-changed=web/dist/");
    } else {
        assert!(
            !is_release,
            "web/dist/ not found — run `npm run build` in the web/ directory first"
        );
        let out_dir = std::env::var("OUT_DIR").unwrap_or_default();
        assert!(!out_dir.is_empty(), "OUT_DIR must be set by Cargo");
        let empty_dir = std::path::Path::new(&out_dir).join("empty-web-dist");
        let created = std::fs::create_dir_all(&empty_dir);
        assert!(
            created.is_ok(),
            "failed to create empty web dist directory at {}: {:?}",
            empty_dir.display(),
            created.err()
        );
        println!("cargo:rustc-env=RESIDUUM_WEB_DIST={}", empty_dir.display());
        if dist_dir.exists() {
            println!("cargo:rerun-if-changed=web/dist");
        } else {
            println!("cargo:rerun-if-changed=web");
        }
    }
}

fn configure_build_info(is_release: bool) {
    let env_version = from_build_env("RESIDUUM_VERSION");
    let env_commit = from_build_env("RESIDUUM_GIT_COMMIT");

    if !is_release && env_version.is_none() && env_commit.is_none() {
        println!("cargo:rustc-env=RESIDUUM_VERSION=dev");
        println!("cargo:rustc-env=RESIDUUM_GIT_COMMIT=dev");
        return;
    }

    let version = env_version
        .or_else(|| git_stdout(&["describe", "--tags", "--always"]))
        .unwrap_or_else(|| "dev".to_string());
    println!("cargo:rustc-env=RESIDUUM_VERSION={version}");

    if let Some(commit) = env_commit.or_else(|| git_stdout(&["rev-parse", "--short=12", "HEAD"])) {
        println!("cargo:rustc-env=RESIDUUM_GIT_COMMIT={commit}");
    }

    watch_git_state();
}

fn from_build_env(name: &str) -> Option<String> {
    println!("cargo:rerun-if-env-changed={name}");
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn git_stdout(args: &[&str]) -> Option<String> {
    std::process::Command::new("git")
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

fn watch_git_state() {
    for git_path in ["HEAD", "logs/HEAD"] {
        if let Some(path) = git_stdout(&["rev-parse", "--git-path", git_path])
            && std::path::Path::new(&path).exists()
        {
            println!("cargo:rerun-if-changed={path}");
        }
    }
}
