use std::fs;
use std::path::{Path, PathBuf};

const GRADLE: &str = "android/app/build.gradle.kts";
const BETA: &str = ".github/workflows/android-beta.yml";
const FORMAL: &str = ".github/workflows/formal-lifecycle.yml";
const IGNORE: &str = "android/.gitignore";

fn read(root: &Path, relative: &str, failures: &mut Vec<String>) -> String {
    match fs::read_to_string(root.join(relative)) {
        Ok(content) => content,
        Err(error) => {
            failures.push(format!("{relative}: cannot read policy file: {error}"));
            String::new()
        }
    }
}

fn require(text: &str, markers: &[&str], scope: &str, failures: &mut Vec<String>) {
    for marker in markers {
        if !text.contains(marker) {
            failures.push(format!("{scope}: missing required marker {marker:?}"));
        }
    }
}

fn actions_are_pinned(workflow: &str, failures: &mut Vec<String>) {
    for line in workflow.lines().map(str::trim) {
        let Some(action) = line.strip_prefix("- uses:") else {
            continue;
        };
        let action = action.trim().split_whitespace().next().unwrap_or_default();
        let valid = action
            .rsplit_once('@')
            .map(|(_, revision)| {
                revision.len() == 40
                    && revision
                        .bytes()
                        .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            })
            .unwrap_or(false);
        if !valid {
            failures.push(format!(
                "GitHub Actions: action must use a full lowercase commit SHA: {line}"
            ));
        }
    }
}

pub fn validate(root: &Path) -> Vec<String> {
    let mut failures = Vec::new();
    let gradle = read(root, GRADLE, &mut failures);
    let beta = read(root, BETA, &mut failures);
    let formal = read(root, FORMAL, &mut failures);
    let ignore = read(root, IGNORE, &mut failures);

    require(
        &gradle,
        &[
            "applicationId = \"dev.codexsweep.opto_sync_opto_sync_flutter\"",
            "validateOptoSyncReleaseSigning",
            "signingConfig = optoSyncReleaseSigningConfig",
            "androiddebugkey",
            "CN=Android Debug",
            "certificate fingerprint does not match the approved key",
            "OPTO_SYNC_ANDROID_CERT_SHA256",
        ],
        "Gradle signing",
        &mut failures,
    );
    if gradle.contains("signingConfigs.getByName(\"debug\")") {
        failures.push("Android signing: debug signing fallback is forbidden".into());
    }
    if gradle.contains("key.properties") || beta.contains("key.properties") {
        failures.push("Android signing: plaintext key.properties loading is forbidden".into());
    }

    require(
        &beta,
        &[
            "workflow_dispatch:",
            "environment: mobile-release",
            "persist-credentials: false",
            "OPTO_SYNC_ANDROID_KEYSTORE_BASE64",
            "OPTO_SYNC_ANDROID_KEYSTORE_PASSWORD",
            "OPTO_SYNC_ANDROID_KEY_ALIAS",
            "OPTO_SYNC_ANDROID_KEY_PASSWORD",
            "OPTO_SYNC_ANDROID_CERT_SHA256",
            "flutter pub get --enforce-lockfile",
            "flutter build appbundle --release",
            "jarsigner -verify",
            "--obfuscate",
            "--split-debug-info",
            "retention-days: 30",
            "shred -u",
        ],
        "Android beta workflow",
        &mut failures,
    );
    actions_are_pinned(&format!("{beta}\n{formal}"), &mut failures);

    require(
        &formal,
        &[
            "cargo test --manifest-path tool/android-release-contract/Cargo.toml",
            "cargo run --quiet --manifest-path tool/android-release-contract/Cargo.toml",
            "flutter pub get --enforce-lockfile",
            "unsigned Android release build unexpectedly succeeded",
            "missing protected signing inputs",
        ],
        "Formal CI release regression gate",
        &mut failures,
    );
    require(
        &ignore,
        &["key.properties", "**/*.keystore", "**/*.jks", "/build/"],
        "Android ignores",
        &mut failures,
    );
    failures
}

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let failures = validate(&root);
    if failures.is_empty() {
        println!("Opto Sync Android release-signing contract is fail-closed.");
        return;
    }
    for failure in failures {
        eprintln!("error: {failure}");
    }
    std::process::exit(1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let root = PathBuf::from(std::env::temp_dir()).join(format!(
                "android-release-contract-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            for relative in [GRADLE, BETA, FORMAL, IGNORE] {
                let target = root.join(relative);
                fs::create_dir_all(target.parent().unwrap()).unwrap();
                fs::copy(
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../..")
                        .join(relative),
                    target,
                )
                .unwrap();
            }
            Self(root)
        }

        fn replace(&self, relative: &str, old: &str, new: &str) {
            let path = self.0.join(relative);
            let text = fs::read_to_string(&path).unwrap();
            assert!(text.contains(old), "fixture marker not found: {old}");
            fs::write(path, text.replace(old, new)).unwrap();
        }

        fn rejects(&self, expected: &str) {
            assert!(
                validate(&self.0)
                    .iter()
                    .any(|failure| failure.contains(expected))
            );
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn current_contract_is_valid() {
        let fixture = Fixture::new();
        assert!(
            validate(&fixture.0).is_empty(),
            "{:?}",
            validate(&fixture.0)
        );
    }

    #[test]
    fn rejects_debug_signing_fallback() {
        let fixture = Fixture::new();
        fixture.replace(
            GRADLE,
            "signingConfig = optoSyncReleaseSigningConfig",
            "signingConfig = signingConfigs.getByName(\"debug\")",
        );
        fixture.rejects("debug signing fallback");
    }

    #[test]
    fn rejects_plaintext_key_properties() {
        let fixture = Fixture::new();
        fixture.replace(
            GRADLE,
            "val optoSyncReleaseStorePath",
            "val forbidden = \"key.properties\"\nval optoSyncReleaseStorePath",
        );
        fixture.rejects("key.properties");
    }

    #[test]
    fn rejects_unpinned_action() {
        let fixture = Fixture::new();
        fixture.replace(
            BETA,
            "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1",
            "actions/checkout@v7",
        );
        fixture.rejects("full lowercase commit SHA");
    }

    #[test]
    fn rejects_missing_cleanup() {
        let fixture = Fixture::new();
        fixture.replace(BETA, "shred -u", "true # cleanup removed");
        fixture.rejects("shred -u");
    }

    #[test]
    fn rejects_missing_unsigned_probe() {
        let fixture = Fixture::new();
        fixture.replace(
            FORMAL,
            "unsigned Android release build unexpectedly succeeded",
            "release smoke check",
        );
        fixture.rejects("unsigned Android release build unexpectedly succeeded");
    }

    #[test]
    fn rejects_missing_expected_fingerprint() {
        let fixture = Fixture::new();
        fixture.replace(
            BETA,
            "OPTO_SYNC_ANDROID_CERT_SHA256",
            "OPTO_SYNC_ANDROID_CERTIFICATE_UNCHECKED",
        );
        fixture.rejects("OPTO_SYNC_ANDROID_CERT_SHA256");
    }

    #[test]
    fn rejects_missing_debug_alias_guard() {
        let fixture = Fixture::new();
        fixture.replace(GRADLE, "androiddebugkey", "uncheckedalias");
        fixture.rejects("androiddebugkey");
    }

    #[test]
    fn rejects_placeholder_identity_drift() {
        let fixture = Fixture::new();
        fixture.replace(
            GRADLE,
            "dev.codexsweep.opto_sync_opto_sync_flutter",
            "com.unapproved.opto",
        );
        fixture.rejects("dev.codexsweep.opto_sync_opto_sync_flutter");
    }

    #[test]
    fn rejects_unlocked_dependencies() {
        let fixture = Fixture::new();
        fixture.replace(
            FORMAL,
            "flutter pub get --enforce-lockfile",
            "flutter pub get",
        );
        fixture.rejects("flutter pub get --enforce-lockfile");
    }

    #[test]
    fn rejects_unignored_android_build_output() {
        let fixture = Fixture::new();
        fixture.replace(IGNORE, "/build/", "/generated-build-output/");
        fixture.rejects("/build/");
    }
}
