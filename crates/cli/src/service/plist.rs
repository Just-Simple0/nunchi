use std::path::Path;

use anyhow::{Context, ensure};

use crate::launchd::{Job, SOCKET_NAME};

const THROTTLE_SECS: u32 = 60;
/// Longer than the 30 seconds an inbox or bridge connection may take to finish.
const EXIT_SECS: u32 = 40;

/// The property list of one job. `port` is the loopback port launchd holds for it.
pub(super) fn render(
    job: &Job,
    label: &str,
    program: &Path,
    home: &Path,
    port: Option<u16>,
) -> anyhow::Result<String> {
    let mut arguments = string(path(program)?)?;
    for argument in job.arguments() {
        arguments.push_str(&string(argument)?);
    }
    let sockets = match port {
        None => String::new(),
        Some(port) => format!(
            "<key>Sockets</key>
<dict>
<key>{SOCKET_NAME}</key>
<dict>
<key>SockNodeName</key>
<string>127.0.0.1</string>
{PORT_KEY}
<string>{port}</string>
<key>SockFamily</key>
<string>IPv4</string>
<key>SockType</key>
<string>stream</string>
</dict>
</dict>
"
        ),
    };
    let label = string(label)?;
    let home = string(path(home)?)?;
    // Umask is decimal in a property list: 63 is octal 077.
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
<key>Label</key>
{label}<key>ProgramArguments</key>
<array>
{arguments}</array>
<key>EnvironmentVariables</key>
<dict>
<key>NUNCHI_HOME</key>
{home}</dict>
<key>KeepAlive</key>
<true/>
<key>ThrottleInterval</key>
<integer>{THROTTLE_SECS}</integer>
<key>ExitTimeOut</key>
<integer>{EXIT_SECS}</integer>
<key>Umask</key>
<integer>63</integer>
<key>StandardOutPath</key>
<string>/dev/null</string>
<key>StandardErrorPath</key>
<string>/dev/null</string>
{sockets}</dict>
</plist>
"#
    ))
}

const PORT_KEY: &str = "<key>SockServiceName</key>";

/// The port in a property list written by [`render`].
pub(super) fn port(plist: &str) -> Option<u16> {
    let (_, rest) = plist.split_once(PORT_KEY)?;
    let (port, _) = rest
        .trim_start()
        .strip_prefix("<string>")?
        .split_once('<')?;
    port.parse().ok()
}

fn path(path: &Path) -> anyhow::Result<&str> {
    path.to_str()
        .with_context(|| format!("not a UTF-8 path: {}", path.display()))
}

fn string(value: &str) -> anyhow::Result<String> {
    ensure!(
        !value.chars().any(char::is_control),
        "a property list cannot hold control characters: {value:?}"
    );
    let escaped = value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    Ok(format!("<string>{escaped}</string>\n"))
}
