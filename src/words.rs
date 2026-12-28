//! The program speaks Russian on a Russian Windows or Mac and English everywhere else.

use std::sync::OnceLock;

/// Whether the menus of the system are in Russian.
#[cfg(windows)]
fn system_is_russian() -> bool {
    use windows::Win32::Globalization::GetUserDefaultUILanguage;
    const RUSSIAN: u16 = 0x19;
    // The lower ten bits are the language, the rest is the country.
    unsafe { GetUserDefaultUILanguage() & 0x3FF == RUSSIAN }
}

#[cfg(target_os = "macos")]
fn system_is_russian() -> bool {
    let all = objc2_foundation::NSLocale::preferredLanguages();
    all.firstObject().is_some_and(|l| l.to_string().starts_with("ru"))
}

/// The text in the language of the system's menus.
pub fn say(english: &'static str, russian: &'static str) -> &'static str {
    static IS_RUSSIAN: OnceLock<bool> = OnceLock::new();
    let is_russian = *IS_RUSSIAN.get_or_init(|| match std::env::var("DEPTHPAPER_LANGUAGE").as_deref() {
        Ok("ru") => true,
        Ok(_) => false,
        Err(_) => system_is_russian(),
    });
    if is_russian { russian } else { english }
}
