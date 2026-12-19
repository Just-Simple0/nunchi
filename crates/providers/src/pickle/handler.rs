//! Catches the Kakao login redirect. The Pickle app owns the `kakao<key>://` scheme, so
//! for the length of a login the scheme's default handler is switched to a tiny
//! AppleScript app that writes the redirect address into `$NUNCHI_HOME`, then switched
//! back. The previous handler is recorded so an interrupted login is restored next time.
//!
//! Approach ported from oheasy `rust/src/handler.rs` at commit 90356628 (MIT License,
//! Copyright (c) 2026 fivetaku); see THIRD_PARTY_NOTICES.md. nunchi switches the
//! handler through JXA (`osascript`) instead of CoreFoundation FFI, so it needs no
//! unsafe code.

use std::path::{Path, PathBuf};
use std::process::Command;

const BUNDLE: &str = "com.nunchi.kakaologin";
const CURRENT_JS: &str = "function run(argv) { ObjC.import('CoreServices'); \
    var handler = ObjC.castRefToObject($.LSCopyDefaultHandlerForURLScheme($(argv[0]))); \
    return handler.isNil() ? '' : handler.js; }";
const SET_JS: &str = "function run(argv) { ObjC.import('CoreServices'); \
    return String($.LSSetDefaultHandlerForURLScheme($(argv[0]), $(argv[1]))); }";
const LSREGISTER: &str = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";

pub(crate) struct Swap {
    scheme: String,
    previous: String,
    record: PathBuf,
}

impl Swap {
    pub(crate) fn begin(home: &Path, redirect_file: &Path, scheme: &str) -> Result<Self, String> {
        ensure_app(home, redirect_file, scheme)?;
        let record = home.join("kakao-handler.txt");
        let current = current(scheme)?;
        let previous = if current.eq_ignore_ascii_case(BUNDLE) {
            std::fs::read_to_string(&record).unwrap_or_default()
        } else {
            std::fs::write(&record, &current)
                .map_err(|err| format!("recording the current Kakao link handler: {err}"))?;
            current
        };
        set(scheme, BUNDLE)?;
        Ok(Self {
            scheme: scheme.to_owned(),
            previous,
            record,
        })
    }

    /// Hands the scheme back to the previous handler. With no previous handler ours
    /// stays registered, which is harmless.
    pub(crate) fn restore(self) {
        let previous = self.previous.trim();
        if !previous.is_empty() && !previous.eq_ignore_ascii_case(BUNDLE) {
            let restored = set(&self.scheme, previous)
                .and_then(|()| current(&self.scheme))
                .is_ok_and(|now| now.eq_ignore_ascii_case(previous));
            if !restored {
                eprintln!(
                    "warning: could not hand the Kakao link back to {previous}; it is recorded in {}",
                    self.record.display()
                );
                return;
            }
        }
        if let Err(err) = std::fs::remove_file(&self.record) {
            eprintln!("warning: could not remove {}: {err}", self.record.display());
        }
    }
}

fn osascript(script: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", script])
        .args(args)
        .output()
        .map_err(|err| format!("cannot run osascript: {err}"))?;
    if !output.status.success() {
        return Err("osascript could not query LaunchServices".into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn current(scheme: &str) -> Result<String, String> {
    osascript(CURRENT_JS, &[scheme])
}

fn set(scheme: &str, bundle: &str) -> Result<(), String> {
    match osascript(SET_JS, &[scheme, bundle])?.as_str() {
        "0" => Ok(()),
        status => Err(format!(
            "LaunchServices refused the Kakao link handler (status {status})"
        )),
    }
}

fn ensure_app(home: &Path, redirect_file: &Path, scheme: &str) -> Result<(), String> {
    let app = home.join("NunchiKakaoLogin.app");
    if !app.is_dir() {
        let target = applescript_string(&redirect_file.display().to_string());
        let script = format!(
            "on open location u\n  do shell script \"umask 077; printf %s \" & quoted form of u & \" > \" & quoted form of {target}\nend open location\n"
        );
        let built = Command::new("/usr/bin/osacompile")
            .arg("-o")
            .arg(&app)
            .args(["-e", &script])
            .output()
            .is_ok_and(|output| output.status.success());
        if !built {
            return Err("could not build the Kakao login handler app (osacompile)".into());
        }
        let plist = app.join("Contents/Info.plist");
        for command in [
            "Delete :CFBundleIdentifier".to_owned(),
            format!("Add :CFBundleIdentifier string {BUNDLE}"),
            "Add :LSBackgroundOnly bool true".into(),
            "Add :CFBundleURLTypes array".into(),
            "Add :CFBundleURLTypes:0 dict".into(),
            "Add :CFBundleURLTypes:0:CFBundleURLName string nunchi-kakao".into(),
            "Add :CFBundleURLTypes:0:CFBundleURLSchemes array".into(),
            format!("Add :CFBundleURLTypes:0:CFBundleURLSchemes:0 string {scheme}"),
        ] {
            // A failed Delete only means the key was absent; the Adds are checked below.
            let _ = Command::new("/usr/libexec/PlistBuddy")
                .args(["-c", &command])
                .arg(&plist)
                .output();
        }
        let registered = Command::new("/usr/libexec/PlistBuddy")
            .args(["-c", "Print :CFBundleURLTypes:0:CFBundleURLSchemes:0"])
            .arg(&plist)
            .output()
            .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).trim() == scheme);
        if !registered {
            return Err("could not register the Kakao scheme in the handler app".into());
        }
    }
    let status = Command::new(LSREGISTER).arg("-f").arg(&app).status();
    if !status.is_ok_and(|status| status.success()) {
        return Err("could not register the Kakao login handler app with LaunchServices".into());
    }
    Ok(())
}

fn applescript_string(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}
