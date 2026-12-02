//! Language of backend-made text (diagnosis, errors). Indonesian unless the UI switched to English.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

static ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn set_english(on: bool) {
    ENGLISH.store(on, Relaxed);
}

pub fn english() -> bool {
    ENGLISH.load(Relaxed)
}

/// `t!("teks {x}", "text {x}")` → String in the current language (inline captures work).
#[macro_export]
macro_rules! t {
    ($id:literal, $en:literal $(,)?) => {
        if $crate::i18n::english() { format!($en) } else { format!($id) }
    };
}

/// For &'static str fields.
pub fn ts(id: &'static str, en: &'static str) -> &'static str {
    if english() { en } else { id }
}

#[cfg(test)]
mod tests {
    #[test]
    fn macro_captures_variables() {
        let n = 3;
        // Only reads the default; other tests run in parallel and expect Indonesian.
        assert_eq!(t!("{n} sektor", "{n} sectors"), "3 sektor");
    }
}
