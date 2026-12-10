//! Language of the native texts (tray menu, notifications, dialogs).
//! Brazilian Portuguese when the system locale is Portuguese, English
//! otherwise. Only the POSIX locale variables are read; without them (the
//! usual case on Windows and macOS) the texts are in English.

use std::sync::OnceLock;

/// Whether native texts should be in Portuguese.
pub fn pt() -> bool {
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
    use super::is_pt;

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
