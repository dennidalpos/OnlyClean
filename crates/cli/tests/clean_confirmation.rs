use serde_json::Value;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

struct TestData(PathBuf);

impl TestData {
    fn new() -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "onlyclean-cli-confirm-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestData {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run_clean(data: &TestData, yes: bool) -> (Value, String) {
    let target = data.0.join("target");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("keep.tmp"), b"keep unless confirmed").unwrap();

    let path = target.to_string_lossy().replace('\\', "\\\\");
    let config = format!(
        "[[custom_rule]]\nname = 'Confirmation test'\npath = \"{path}\"\naction = 'report_only'\n"
    );
    let config_path = data.0.join("config.toml");
    std::fs::write(&config_path, config).unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_onlyclean"));
    command.env("ONLYCLEAN_LANG", "en");
    command.arg("--config").arg(&config_path).args([
        "clean",
        "--only",
        "custom:confirmation_test",
        "--json",
    ]);
    if yes {
        command.arg("--yes");
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdin.take()); // EOF answers No when confirmation is required.
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert!(
        target.join("keep.tmp").exists(),
        "report_only never deletes"
    );
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    (json, stderr)
}

#[test]
fn json_clean_still_requires_confirmation_unless_yes_is_given() {
    let data = TestData::new();

    let (declined, prompt) = run_clean(&data, false);
    assert_eq!(declined["dry_run"], true);
    assert!(prompt.contains("Clean 1 files?"), "{prompt}");

    let (confirmed, prompt) = run_clean(&data, true);
    assert_eq!(confirmed["dry_run"], false);
    assert!(prompt.is_empty(), "--yes should not prompt: {prompt}");
}
