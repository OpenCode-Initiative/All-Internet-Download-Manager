//! Language of the native texts (tray menu, notifications, dialogs).
//! The `language` preference picks English or Brazilian Portuguese; on
//! "auto" it follows the system: Portuguese when the locale is Portuguese,
//! English otherwise. Only the POSIX locale variables are read; without them
//! (the usual case on Windows and macOS) "auto" means English.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

const AUTO: u8 = 0;
const ENGLISH: u8 = 1;
const PORTUGUESE: u8 = 2;

static CHOICE: AtomicU8 = AtomicU8::new(AUTO);

/// Applies the `language` preference: "en", "pt-BR" or anything else for auto.
pub fn set_language(language: &str) {
    CHOICE.store(choice(language), Ordering::Relaxed);
}

fn choice(language: &str) -> u8 {
    match language {
        "en" => ENGLISH,
        "pt-BR" => PORTUGUESE,
        _ => AUTO,
    }
}

/// Whether native texts should be in Portuguese.
pub fn pt() -> bool {
    match CHOICE.load(Ordering::Relaxed) {
        ENGLISH => false,
        PORTUGUESE => true,
        _ => system_pt(),
    }
}

fn system_pt() -> bool {
    static PT: OnceLock<bool> = OnceLock::new();
    *PT.get_or_init(|| is_pt(|key| std::env::var(key).ok()))
}

/// Picks the text for the current language.
pub fn text(en: &'static str, pt_br: &'static str) -> &'static str {
    if pt() { pt_br } else { en }
}

/// POSIX precedence: `LC_ALL`, then `LC_MESSAGES`, then `LANG`. Empty values
/// are skipped.
fn is_pt(var: impl Fn(&str) -> Option<String>) -> bool {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|key| var(key).filter(|value| !value.is_empty()))
        .is_some_and(|value| value.to_ascii_lowercase().starts_with("pt"))
}

#[cfg(test)]
mod tests {
    use super::{AUTO, ENGLISH, PORTUGUESE, choice, is_pt};

    #[test]
    fn reads_the_preference() {
        assert_eq!(choice("en"), ENGLISH);
        assert_eq!(choice("pt-BR"), PORTUGUESE);
        assert_eq!(choice("auto"), AUTO);
        assert_eq!(choice(""), AUTO);
        assert_eq!(choice("fr"), AUTO);
    }

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |key| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    #[test]
    fn follows_posix_precedence() {
        assert!(is_pt(env(&[("LANG", "pt_BR.UTF-8")])));
        assert!(!is_pt(env(&[("LANG", "en_US.UTF-8")])));
        assert!(!is_pt(env(&[])));
        assert!(!is_pt(env(&[("LC_ALL", "C"), ("LANG", "pt_BR.UTF-8")])));
        assert!(is_pt(env(&[("LC_ALL", ""), ("LC_MESSAGES", "pt_PT")])));
    }
}
