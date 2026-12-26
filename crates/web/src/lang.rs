//! Only a language, never the browser's header, reaches a view.
use axum::http::{HeaderMap, header};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Lang {
    Ko,
    En,
}

impl std::str::FromStr for Lang {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "ko" => Ok(Self::Ko),
            "en" => Ok(Self::En),
            _ => Err("expected ko or en"),
        }
    }
}

impl Lang {
    pub(crate) const fn t<'a>(self, ko: &'a str, en: &'a str) -> &'a str {
        match self {
            Self::Ko => ko,
            Self::En => en,
        }
    }

    pub(crate) const fn code(self) -> &'static str {
        self.t("ko", "en")
    }

    pub(crate) fn browser(headers: &HeaderMap) -> Self {
        let mut best = (0, Self::En);
        for value in headers.get_all(header::ACCEPT_LANGUAGE) {
            let Ok(line) = value.to_str() else { continue };
            for item in line.split(',') {
                // Strictly greater keeps the first on ties and excludes zero.
                if let Some((q, lang)) = preference(item)
                    && q > best.0
                {
                    best = (q, lang);
                }
            }
        }
        best.1
    }

    pub(crate) fn terminal() -> Self {
        locale(
            ["LC_ALL", "LC_MESSAGES", "LANG"].map(|key| std::env::var_os(key).unwrap_or_default()),
        )
    }
}

fn locale(values: [std::ffi::OsString; 3]) -> Lang {
    match values
        .iter()
        .find(|s| !s.is_empty())
        .and_then(|s| s.to_str())
    {
        Some(s) if s.split(['_', '-', '.']).next() == Some("ko") => Lang::Ko,
        _ => Lang::En,
    }
}

fn preference(item: &str) -> Option<(u16, Lang)> {
    let (tag, weight) = match item.split_once(';') {
        None => (item, 1000),
        Some((tag, param)) => {
            let (key, value) = param.trim().split_once('=')?;
            if !key.trim().eq_ignore_ascii_case("q") {
                return None;
            }
            (tag, quality(value.trim())?)
        }
    };
    let mut parts = tag.trim().split('-');
    let lang = parts.next()?.to_ascii_lowercase().parse().ok()?;
    if parts.any(|p| !(1..=8).contains(&p.len()) || !p.bytes().all(|c| c.is_ascii_alphanumeric())) {
        return None;
    }
    Some((weight, lang))
}

/// Thousandths, without accepting signs, exponents or non-finite floats.
fn quality(value: &str) -> Option<u16> {
    let (whole, digits) = value.split_once('.').unwrap_or((value, ""));
    if digits.len() > 3 || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    match whole {
        "1" if digits.bytes().all(|c| c == b'0') => Some(1000),
        "0" => Some(
            digits
                .bytes()
                .zip([100, 10, 1])
                .map(|(d, place)| u16::from(d - b'0') * place)
                .sum(),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_nonempty_locale_wins() {
        for (values, expected) in [
            (["ko", "C", ""], Lang::Ko),
            (["C", "ko", "ko"], Lang::En),
            (["", "ko_KR.UTF-8", "en"], Lang::Ko),
            (["", "", "ko-KR"], Lang::Ko),
            (["", "", "ko.UTF-8"], Lang::Ko),
            (["", "", "kok"], Lang::En),
            (["", "", ""], Lang::En),
        ] {
            assert_eq!(locale(values.map(Into::into)), expected);
        }
    }
}
