//! The program speaks Russian on a Russian Windows and English everywhere else.

use std::sync::OnceLock;

use windows::Win32::Globalization::GetUserDefaultUILanguage;

const RUSSIAN: u16 = 0x19;

/// The text in the language of the Windows menus.
pub fn say(english: &'static str, russian: &'static str) -> &'static str {
    static IS_RUSSIAN: OnceLock<bool> = OnceLock::new();
    let is_russian = *IS_RUSSIAN.get_or_init(|| match std::env::var("DEPTHPAPER_LANGUAGE").as_deref() {
        Ok("ru") => true,
        Ok(_) => false,
        // The lower ten bits are the language, the rest is the country.
        Err(_) => unsafe { GetUserDefaultUILanguage() & 0x3FF == RUSSIAN },
    });
    if is_russian { russian } else { english }
}
