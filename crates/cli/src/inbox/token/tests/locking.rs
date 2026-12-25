use super::*;
use nunchi_providers::keychain::StoreError;
use std::fs::{self, TryLockError};
use std::io::ErrorKind;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

const CHILD_TEST: &str = "inbox::token::tests::locking::consume_child";
const TIMEOUT: Duration = Duration::from_secs(60);

enum Role {
    Parent,
    Child,
}

struct FileStore {
    home: PathBuf,
    role: Role,
}

fn wait_for(path: &Path) {
    let deadline = Instant::now() + TIMEOUT;
    while !path.try_exists().unwrap() {
        assert!(Instant::now() < deadline, "missing marker: {path:?}");
        std::thread::yield_now();
    }
}

impl SecretStore for FileStore {
    fn get(&self, account: &str) -> Result<Option<String>, StoreError> {
        let result = match fs::read_to_string(self.home.join(account)) {
            Ok(value) => Some(value),
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            Err(err) => panic!("test store read failed: {err}"),
        };
        if account.starts_with("bootstrap-") {
            match self.role {
                Role::Parent => {
                    // Pause inside consume, after reading the record but before deleting it.
                    File::create(self.home.join("parent-inside")).unwrap();
                    wait_for(&self.home.join("child-contending"));
                    assert!(!self.home.join("child-inside").exists());
                }
                Role::Child => {
                    File::create(self.home.join("child-inside")).unwrap();
                    assert!(!self.home.join("parent-inside").exists());
                }
            }
        }
        Ok(result)
    }

    fn delete(&self, account: &str) -> Result<bool, StoreError> {
        match fs::remove_file(self.home.join(account)) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => panic!("test store delete failed: {err}"),
        }
        if matches!(self.role, Role::Parent) {
            fs::remove_file(self.home.join("parent-inside")).unwrap();
        }
        // A second delete must not mask a missing lock by reporting false.
        Ok(true)
    }

    fn create(&self, _: &str, _: &str) -> Result<(), StoreError> {
        unreachable!("consume never creates a secret")
    }

    fn set(&self, _: &str, _: &str) -> Result<(), StoreError> {
        unreachable!("consume never updates a secret")
    }
}

fn consumer(home: &Path, role: Role) -> Token {
    let mut token = Token::for_home("alpha".into(), home).unwrap();
    token.store = Arc::new(FileStore {
        home: home.to_owned(),
        role,
    });
    token
}

#[test]
#[ignore = "re-executed by the parent with a private file store"]
fn consume_child() {
    assert_eq!(std::env::var("NUNCHI_LOCK_ROLE").unwrap(), "child");
    let home = PathBuf::from(std::env::var_os("NUNCHI_LOCK_HOME").unwrap());
    let token = consumer(&home, Role::Child);
    let code = fs::read_to_string(home.join("candidate")).unwrap();
    wait_for(&home.join("parent-inside"));
    let probe = File::open(home.join("inbox.lock")).unwrap();
    let contended = matches!(probe.try_lock_shared(), Err(TryLockError::WouldBlock));
    drop(probe);
    File::create(home.join("child-contending")).unwrap();
    assert!(
        contended,
        "parent read the bootstrap record without an exclusive lock"
    );
    let result = token.consume(&code).unwrap();
    assert!(result.is_none(), "child also received a token");
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if self.0.try_wait().unwrap().is_none() {
            self.0.kill().unwrap();
            self.0.wait().unwrap();
        }
    }
}

#[test]
fn independent_consumers_share_the_file_lock_and_only_one_gets_the_token() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let parent = consumer(home, Role::Parent);
    let value = random().unwrap();
    let code = random().unwrap();
    fs::write(home.join("candidate"), &code).unwrap();
    fs::write(home.join(parent.account()), &value).unwrap();
    fs::write(
        home.join(parent.bootstrap_account()),
        format!("{}:{code}", u64::MAX),
    )
    .unwrap();
    File::create(home.join("inbox.lock")).unwrap();
    let mut child = ChildGuard(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", CHILD_TEST, "--ignored", "--nocapture"])
            .env("NUNCHI_LOCK_HOME", home)
            .env("NUNCHI_LOCK_ROLE", "child")
            .spawn()
            .unwrap(),
    );
    assert!(parent.consume(&code).unwrap().as_ref() == Some(&value));
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            assert!(status.success(), "child failed: {status}");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "child did not finish after unlock"
        );
        std::thread::yield_now();
    }
    assert!(home.join("child-inside").is_file());
}
