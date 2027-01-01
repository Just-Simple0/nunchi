use std::fs::{File, Permissions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Context;
use rustix::fs::OFlags;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::time::{FormatTime, SystemTime};

const MAX_BYTES: u64 = 5 << 20;
const TRUNCATED: &[u8] = b"...[truncated]\n";

/// The log file of one launchd job, capped at [`MAX_BYTES`] plus one rotated file of that size.
#[derive(Clone)]
pub(crate) struct Log(Arc<Mutex<Rotating>>);

impl Log {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        Self::with_limit(path, MAX_BYTES).with_context(|| format!("opening {}", path.display()))
    }

    fn with_limit(path: &Path, limit: u64) -> anyhow::Result<Self> {
        nunchi_core::prepare_home(path.parent().context("log path has no directory")?)?;
        Ok(Self(Arc::new(Mutex::new(Rotating::open(path, limit)?))))
    }

    /// Records a failure directly: the subscriber may not exist yet, or may filter it out.
    pub fn error(&self, text: &str) {
        let mut line = String::new();
        if SystemTime.format_time(&mut Writer::new(&mut line)).is_err() {
            line.clear();
        }
        line.push_str(&format!(" ERROR nunchi: {}\n", crate::terminal_text(text)));
        if let Err(err) = self.clone().write_all(line.as_bytes()) {
            eprintln!("nunchi: cannot write the log: {err}");
        }
    }

    pub fn record_panics(&self) {
        let log = self.clone();
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            log.error(&info.to_string());
            previous(info);
        }));
    }
}

impl Write for Log {
    fn write(&mut self, record: &[u8]) -> std::io::Result<usize> {
        let mut file = self.0.lock().unwrap_or_else(|err| err.into_inner());
        file.append(record)?;
        Ok(record.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Log {
    type Writer = Self;

    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}

struct Rotating {
    path: PathBuf,
    limit: u64,
    file: File,
    size: u64,
}

impl Rotating {
    fn open(path: &Path, limit: u64) -> std::io::Result<Self> {
        // NONBLOCK keeps a FIFO in the log's place from hanging the job.
        let file = File::options()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
            .open(path)?;
        if !file.metadata()?.is_file() {
            return Err(not_a_file());
        }
        file.set_permissions(Permissions::from_mode(0o600))?;
        Ok(Self {
            path: path.to_owned(),
            limit,
            size: file.metadata()?.len(),
            file,
        })
    }

    /// Appends one whole record; tracing hands over each event in a single write.
    fn append(&mut self, record: &[u8]) -> std::io::Result<()> {
        let limit = usize::try_from(self.limit).unwrap_or(usize::MAX);
        let shortened;
        let record = if record.len() > limit {
            let mut end = limit.saturating_sub(TRUNCATED.len());
            // Do not cut a UTF-8 character in half.
            while end > 0 && record[end] & 0xC0 == 0x80 {
                end -= 1;
            }
            shortened = [&record[..end], TRUNCATED].concat();
            &shortened
        } else {
            record
        };
        let length = record.len() as u64;
        if self.size > 0 && self.size.saturating_add(length) > self.limit {
            // Renaming would move a link put in the log's place into the rotated file's.
            if !std::fs::symlink_metadata(&self.path)?.is_file() {
                return Err(not_a_file());
            }
            let mut rotated = self.path.clone().into_os_string();
            rotated.push(".1");
            std::fs::rename(&self.path, rotated)?;
            *self = Self::open(&self.path, self.limit)?;
        }
        self.file.write_all(record)?;
        self.size += length;
        Ok(())
    }
}

/// Why a job would refuse the log at `path`. Only looks; a log not written yet is fine.
pub(crate) fn refusal(path: &Path) -> std::io::Result<Option<&'static str>> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_symlink() => Ok(Some("is a symbolic link")),
        Ok(meta) if !meta.is_file() => Ok(Some("is not a regular file")),
        Ok(_) => Ok(None),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn not_a_file() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, "not a regular file")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
                let name = path.file_name().unwrap().to_str().unwrap().to_owned();
                (name, std::fs::read(path).unwrap())
            })
            .collect();
        files.sort();
        files
    }

    #[test]
    fn rotation_keeps_two_private_files_within_the_limit() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("logs/daemon.log");
        let mut log = Log::with_limit(&path, 10).unwrap();
        for record in ["11111\n", "2222\n", "33333\n"] {
            log.write_all(record.as_bytes()).unwrap();
        }
        // A new process continues the same file and its size.
        let mut log = Log::with_limit(&path, 10).unwrap();
        log.write_all(b"444\n").unwrap();
        log.write_all(b"5\n").unwrap();
        let dir = path.parent().unwrap();
        assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(
            files(dir),
            [
                ("daemon.log".to_owned(), b"5\n".to_vec()),
                ("daemon.log.1".to_owned(), b"33333\n444\n".to_vec()),
            ]
        );
    }

    #[test]
    fn oversized_record_is_cut_at_a_character_to_fit_the_limit() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("logs/daemon.log");
        let limit = TRUNCATED.len() as u64 + 4;
        let mut log = Log::with_limit(&path, limit).unwrap();
        log.write_all("가나다라마바사아자차".as_bytes()).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.as_bytes(), ["가".as_bytes(), TRUNCATED].concat());
        assert!(text.len() as u64 <= limit);
    }

    fn outside(home: &Path) -> PathBuf {
        let target = home.join("outside");
        std::fs::write(&target, "kept").unwrap();
        std::fs::create_dir(home.join("logs")).unwrap();
        target
    }

    #[test]
    fn linked_log_file_is_refused_and_its_target_left_alone() {
        let home = tempfile::tempdir().unwrap();
        let target = outside(home.path());
        let mode = target.metadata().unwrap().permissions().mode();
        let path = home.path().join("logs/daemon.log");
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert!(Log::open(&path).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "kept");
        assert_eq!(target.metadata().unwrap().permissions().mode(), mode);
    }

    #[test]
    fn log_that_is_not_a_regular_file_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("daemon.log");
        let made = std::process::Command::new("/usr/bin/mkfifo")
            .arg(&path)
            .status()
            .unwrap();
        assert!(made.success());
        // With a reader the open succeeds, so only the type check can refuse it.
        let reader = File::options()
            .read(true)
            .custom_flags(OFlags::NONBLOCK.bits() as i32)
            .open(&path)
            .unwrap();
        assert!(Log::open(&path).is_err());
        // Without one, a plain open would wait for a reader forever.
        drop(reader);
        assert!(Log::open(&path).is_err());
    }

    #[test]
    fn log_replaced_by_a_link_is_refused_at_rotation() {
        let home = tempfile::tempdir().unwrap();
        let target = outside(home.path());
        let path = home.path().join("logs/daemon.log");
        let mut log = Log::with_limit(&path, 10).unwrap();
        log.write_all(b"11111111\n").unwrap();
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert!(log.write_all(b"2222\n").is_err());
        assert!(path.symlink_metadata().unwrap().is_symlink());
        assert!(!home.path().join("logs/daemon.log.1").exists());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "kept");
    }

    #[test]
    fn panic_reaches_the_log_as_one_line() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("logs/daemon.log");
        Log::open(&path).unwrap().record_panics();
        let payload = "boom-from-log-test\nforged";
        assert!(
            std::thread::spawn(move || panic!("{payload}"))
                .join()
                .is_err()
        );
        let text = std::fs::read_to_string(&path).unwrap();
        let line = text
            .lines()
            .find(|line| line.contains("boom-from-log-test"));
        assert!(line.unwrap().contains("forged"));
    }
}
