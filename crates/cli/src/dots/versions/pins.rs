use anyhow::Context;

const REQUIREMENTS: &str = include_str!("../../../../../.github/dots-bridge-requirements.txt");
const CI: &str = include_str!("../../../../../.github/workflows/ci.yml");

pub(super) fn expected() -> anyhow::Result<[(&'static str, &'static str); 3]> {
    let version = |prefix: &str| {
        REQUIREMENTS
            .lines()
            .find_map(|line| line.strip_prefix(prefix))
            .and_then(|rest| rest.split_whitespace().next())
            .context("missing dots-bridge dependency pin")
    };
    let commit = CI
        .split_once("git+https://github.com/uezo/dots-bridge@")
        .and_then(|(_, rest)| rest.split_once('\''))
        .map(|(sha, _)| sha)
        .filter(|sha| sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("missing dots-bridge commit pin")?;
    Ok([
        ("dots-bridge", commit),
        ("uvicorn", version("uvicorn==")?),
        ("h11", version("h11==")?),
    ])
}

/// A standard-library interpreter with just the metadata needed by the stand-ins.
#[cfg(test)]
pub(crate) fn test_python(home: &std::path::Path) -> std::path::PathBuf {
    use std::fs;
    let output = std::process::Command::new("/usr/bin/xcrun")
        .args(["-f", "python3"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let real = fs::canonicalize(String::from_utf8(output.stdout).unwrap().trim()).unwrap();
    let bin = real.parent().unwrap();
    let version = bin.parent().unwrap().file_name().unwrap().to_str().unwrap();
    let venv = home.join("dots/venv");
    let python = venv.join("bin/python");
    fs::create_dir_all(venv.join("bin")).unwrap();
    std::os::unix::fs::symlink(&real, &python).unwrap();
    fs::write(
        venv.join("pyvenv.cfg"),
        format!(
            "home = {}\ninclude-system-site-packages = false\n",
            bin.display()
        ),
    )
    .unwrap();
    let site = venv.join(format!("lib/python{version}/site-packages"));
    for (name, value) in expected().unwrap() {
        let dir = site.join(format!("{}-1.dist-info", name.replace('-', "_")));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("METADATA"),
            format!("Name: {name}\nVersion: {value}\n"),
        )
        .unwrap();
        fs::write(
            dir.join("direct_url.json"),
            format!(r#"{{"vcs_info":{{"vcs":"git","commit_id":"{value}"}}}}"#),
        )
        .unwrap();
    }
    python
}
