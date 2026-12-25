//! The one MyGS language (Steam's names, `settings_registry` `language`) as Epic locale codes
//! for Legendary's `--language`.
const LANGUAGES: &[(&str, &str, &str)] = &[
    ("english", "en", "English"),
    ("french", "fr", "Français"),
    ("german", "de", "Deutsch"),
    ("italian", "it", "Italiano"),
    ("spanish", "es-ES", "Español"),
    ("latam", "es-MX", "Español (Latinoamérica)"),
    ("japanese", "ja", "日本語"),
    ("koreana", "ko", "한국어"),
    ("schinese", "zh-Hans", "简体中文"),
    ("tchinese", "zh-Hant", "繁體中文"),
    ("russian", "ru", "Русский"),
    ("polish", "pl", "Polski"),
    ("brazilian", "pt-BR", "Português (Brasil)"),
    ("portuguese", "pt", "Português"),
    ("turkish", "tr", "Türkçe"),
    ("arabic", "ar", "العربية"),
    ("thai", "th", "ไทย"),
    ("dutch", "nl", "Nederlands"),
    ("czech", "cs", "Čeština"),
    ("hungarian", "hu", "Magyar"),
    ("swedish", "sv", "Svenska"),
    ("danish", "da", "Dansk"),
    ("finnish", "fi", "Suomi"),
    ("norwegian", "no", "Norsk"),
    ("ukrainian", "uk", "Українська"),
    ("greek", "el", "Ελληνικά"),
    ("romanian", "ro", "Română"),
    ("bulgarian", "bg", "Български"),
    ("vietnamese", "vi", "Tiếng Việt"),
    ("indonesian", "id", "Bahasa Indonesia"),
];

/// The Epic code for a MyGS language name.
pub fn language_code(name: &str) -> Option<&'static str> {
    LANGUAGES
        .iter()
        .find(|(n, _, _)| *n == name)
        .map(|(_, c, _)| *c)
}

/// The MyGS language name for an Epic code.
pub fn language_name(code: &str) -> Option<&'static str> {
    LANGUAGES
        .iter()
        .find(|(_, c, _)| *c == code)
        .map(|(n, _, _)| *n)
}

/// Store page choices use MyGS names as ids and localized display labels.
pub(crate) fn language_labels() -> impl Iterator<Item = (&'static str, &'static str)> {
    LANGUAGES.iter().map(|&(name, _, label)| (name, label))
}
