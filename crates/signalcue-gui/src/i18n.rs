//! Localisation.
//!
//! Messages live in `locales/*.ftl` and are compiled into the binary, so the
//! packaged application never needs external files (SPEC §9). The public API is
//! deliberately tiny: `t(lang, key)`.

use fluent_templates::{LanguageIdentifier, Loader, static_loader};

static_loader! {
    static LOCALES = {
        locales: "./locales",
        fallback_language: "en",
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    It,
    En,
}

impl Lang {
    pub fn from_code(code: &str) -> Self {
        if code.to_ascii_lowercase().starts_with("it") {
            Lang::It
        } else {
            Lang::En
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::It => "it",
            Lang::En => "en",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Lang::It => "IT",
            Lang::En => "EN",
        }
    }

    fn id(self) -> LanguageIdentifier {
        self.code().parse().unwrap_or_else(|_| {
            "en".parse()
                .expect("la lingua di fallback deve essere valida")
        })
    }
}

pub fn t(lang: Lang, key: &str) -> String {
    LOCALES.lookup(&lang.id(), key)
}

/// Translate and mark a missing key loudly instead of showing an empty label.
pub fn tf(lang: Lang, key: &str) -> String {
    LOCALES
        .try_lookup(&lang.id(), key)
        .unwrap_or_else(|| format!("!{key}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_keys_resolve_in_both_languages() {
        for lang in [Lang::It, Lang::En] {
            let value = tf(lang, "sources-title");
            assert!(!value.starts_with('!'), "{lang:?} -> {value}");
        }
    }

    #[test]
    fn italian_and_english_differ() {
        assert_ne!(t(Lang::It, "log-clear"), t(Lang::En, "log-clear"));
    }

    #[test]
    fn missing_keys_are_marked() {
        assert_eq!(tf(Lang::En, "chiave-inesistente"), "!chiave-inesistente");
    }
}
