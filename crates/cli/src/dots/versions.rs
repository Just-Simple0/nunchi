use anyhow::{Context, ensure};
use std::process::Command;

mod pins;
#[cfg(test)]
pub(crate) use pins::test_python;

const GUIDE: &str = "rebuild the venv (docs/providers/dots.md section 3)";

pub(super) fn check(mut sandbox: Command) -> anyhow::Result<()> {
    let pins = pins::expected()?;
    let output = sandbox
        .args(["-IB", "-c", include_str!("versions.py")])
        .args(pins.map(|(name, _)| name))
        .output()
        .context("starting the sandboxed dots-bridge version check")?;
    let actual: [String; 3] = serde_json::from_slice(&output.stdout)
        .ok()
        .filter(|_| output.status.success())
        .with_context(|| format!("could not check dots-bridge versions; {GUIDE}"))?;
    for ((name, expected), installed) in pins.into_iter().zip(actual) {
        ensure!(
            installed == expected,
            "{name}: installed {}, expected {expected}; {GUIDE}",
            crate::terminal_text(&installed)
        );
    }
    Ok(())
}

#[test]
fn version_diagnostic_escapes_controls_even_in_valid_json() {
    let mut probe = Command::new("/bin/sh");
    probe.args([
        "-c",
        r#"printf '%s' "$1""#,
        "probe",
        r#"["bad\u001b[2J\nversion","x","y"]"#,
    ]);
    let message = check(probe).unwrap_err().to_string();
    assert!(message.contains("version") && message.contains("bad"));
    assert!(!message.chars().any(char::is_control));
}
