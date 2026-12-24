//! The one-time login code and the secrets of the single session it opens. Everything lives
//! in memory, so stopping the server ends the session.

use std::fmt::Write;
use std::time::Duration;

use subtle::ConstantTimeEq;
use tokio::time::Instant;

const CODE_TTL: Duration = Duration::from_secs(600);

/// 256 random bits as hex.
pub(crate) fn random() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| std::io::Error::other(err.to_string()))?;
    Ok(bytes.iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    }))
}

/// Compares secrets in time independent of where they differ.
pub(crate) fn same(secret: &str, candidate: &str) -> bool {
    secret.as_bytes().ct_eq(candidate.as_bytes()).into()
}

pub(crate) struct Secrets {
    /// The only `Host` this server answers to.
    pub authority: String,
    /// The only `Origin` a request that changes something may come from.
    pub origin: String,
    /// Path prefix of everything behind the login. Browsers send cookies to every port of a
    /// host, so the cookie is scoped to a path another local server cannot guess.
    pub base: String,
    /// Named after the port so two dashboards do not overwrite each other.
    pub cookie: String,
    pub session: String,
    pub csrf: String,
}

impl Secrets {
    pub fn new(port: u16) -> std::io::Result<Self> {
        let authority = format!("127.0.0.1:{port}");
        Ok(Self {
            origin: format!("http://{authority}"),
            authority,
            base: format!("/s/{}", random()?),
            cookie: format!("nunchi_web_{port}"),
            session: random()?,
            csrf: random()?,
        })
    }
}

/// The code is 256 random bits, so wrong guesses are not counted: a limit would only let
/// another local program lock the owner out.
pub(crate) struct Login {
    code: Option<String>,
    expires: Instant,
    opened: bool,
}

impl Login {
    pub fn new(code: String, now: Instant) -> Self {
        Self {
            code: Some(code),
            expires: now + CODE_TTL,
            opened: false,
        }
    }

    /// Spends the code. It opens the one session this server run has. False for a code that
    /// is wrong, already used or expired.
    pub fn redeem(&mut self, candidate: &str, now: Instant) -> bool {
        let valid = now < self.expires
            && self
                .code
                .as_deref()
                .is_some_and(|code| same(code, candidate));
        if valid {
            self.code = None;
            self.opened = true;
        }
        valid
    }

    /// Whether the code was redeemed, so a session cookie can be genuine at all.
    pub fn opened(&self) -> bool {
        self.opened
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_works_once() {
        let now = Instant::now();
        let mut login = Login::new("code".into(), now);
        assert!(!login.opened());
        assert!(login.redeem("code", now));
        assert!(login.opened());
        assert!(!login.redeem("code", now));
    }

    #[test]
    fn code_expires_after_ten_minutes() {
        let now = Instant::now();
        let mut login = Login::new("code".into(), now);
        assert!(!login.redeem("code", now + CODE_TTL));
        let just_in_time = now + CODE_TTL - Duration::from_millis(1);
        assert!(login.redeem("code", just_in_time));
    }
}
