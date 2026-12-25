//! Store content preferences are independent of launch backend and existing installs.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};

pub const LANGUAGES: &[(&str, &str)] = &[
    ("english", "English"),
    ("arabic", "Arabic"),
    ("brazilian", "Português (Brasil)"),
    ("bulgarian", "Български"),
    ("schinese", "简体中文"),
    ("tchinese", "繁體中文"),
    ("czech", "Čeština"),
    ("danish", "Dansk"),
    ("dutch", "Nederlands"),
    ("finnish", "Suomi"),
    ("french", "Français"),
    ("german", "Deutsch"),
    ("greek", "Ελληνικά"),
    ("hungarian", "Magyar"),
    ("indonesian", "Bahasa Indonesia"),
    ("italian", "Italiano"),
    ("japanese", "日本語"),
    ("koreana", "한국어"),
    ("norwegian", "Norsk"),
    ("polish", "Polski"),
    ("portuguese", "Português"),
    ("romanian", "Română"),
    ("russian", "Русский"),
    ("spanish", "Español"),
    ("latam", "Español (Latinoamérica)"),
    ("swedish", "Svenska"),
    ("thai", "ไทย"),
    ("turkish", "Türkçe"),
    ("ukrainian", "Українська"),
    ("vietnamese", "Tiếng Việt"),
];
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    pub library_directories: Vec<PathBuf>,
    pub default_library: PathBuf,
    pub language: String,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GameSettings {
    language: Option<String>,
}
fn valid_language(language: &str) -> Result<()> {
    ensure!(
        LANGUAGES.iter().any(|(id, _)| *id == language),
        "Choose a supported Steam language"
    );
    Ok(())
}
fn locale_language(locale: &str) -> &'static str {
    let language = locale.to_ascii_lowercase().replace('-', "_");
    match language.split(['_', '.', ':']).next().unwrap_or("") {
        "ar" => "arabic",
        "pt" if language.starts_with("pt_br") => "brazilian",
        "pt" => "portuguese",
        "zh" if language.starts_with("zh_tw") || language.starts_with("zh_hk") => "tchinese",
        "zh" => "schinese",
        "bg" => "bulgarian",
        "cs" => "czech",
        "da" => "danish",
        "nl" => "dutch",
        "fi" => "finnish",
        "fr" => "french",
        "de" => "german",
        "el" => "greek",
        "hu" => "hungarian",
        "id" => "indonesian",
        "it" => "italian",
        "ja" => "japanese",
        "ko" => "koreana",
        "no" | "nb" => "norwegian",
        "pl" => "polish",
        "ro" => "romanian",
        "ru" => "russian",
        "es" if language.starts_with("es_419") || language.starts_with("es_mx") => "latam",
        "es" => "spanish",
        "sv" => "swedish",
        "th" => "thai",
        "tr" => "turkish",
        "uk" => "ukrainian",
        "vi" => "vietnamese",
        _ => "english",
    }
}
fn defaults() -> Result<Settings> {
    let library = crate::steam::default_managed_library()?;
    let locale = ["LC_ALL", "LC_MESSAGES", "LANGUAGE", "LANG"]
        .iter()
        .find_map(|key| std::env::var(key).ok().filter(|value| !value.is_empty()))
        .unwrap_or_default();
    Ok(Settings {
        library_directories: vec![library.clone()],
        default_library: library,
        language: locale_language(&locale).into(),
    })
}
fn normalized_directory(path: &Path) -> Result<PathBuf> {
    ensure!(
        path.is_absolute()
            && path.as_os_str().len() <= 4096
            && !path.as_os_str().as_encoded_bytes().contains(&0)
            && !path
                .components()
                .any(|part| matches!(part, Component::ParentDir | Component::CurDir)),
        "Choose an absolute Steam library folder"
    );
    let ancestor = path
        .ancestors()
        .find(|part| part.exists())
        .context("Steam storage is unavailable")?;
    ensure!(ancestor.is_dir(), "Steam storage must be a folder");
    Ok(ancestor.canonicalize()?.join(path.strip_prefix(ancestor)?))
}
fn validate(settings: &mut Settings, official: &[PathBuf]) -> Result<()> {
    valid_language(&settings.language)?;
    ensure!(
        !settings.library_directories.is_empty() && settings.library_directories.len() <= 16,
        "Choose between one and sixteen MyGS Steam folders"
    );
    settings.default_library = normalized_directory(&settings.default_library)?;
    for path in &mut settings.library_directories {
        *path = normalized_directory(path)?;
        ensure!(
            !official.iter().any(|other| {
                let other = other.canonicalize().unwrap_or_else(|_| other.clone());
                path.starts_with(&other) || other.starts_with(&*path)
            }),
            "Steam owns this library. Choose a separate MyGS folder; existing games remain discoverable"
        );
    }
    settings.library_directories.sort();
    settings.library_directories.dedup();
    ensure!(
        settings
            .library_directories
            .contains(&settings.default_library),
        "The default Steam folder must be one of the selected MyGS folders"
    );
    Ok(())
}
/// New MyGS content must never be placed inside an official-client library.
pub fn validate_destination(path: &Path) -> Result<PathBuf> {
    let normalized = normalized_directory(path)?;
    let mut settings = Settings {
        library_directories: vec![normalized.clone()],
        default_library: normalized.clone(),
        language: "english".into(),
    };
    validate(
        &mut settings,
        &crate::steam::library_roots(&crate::steam::default_client_roots()),
    )?;
    Ok(normalized)
}
pub(crate) fn installation_directory(
    selected: &Path,
    app: &str,
    official: &[PathBuf],
) -> Result<PathBuf> {
    crate::valid_app(app)?;
    let normalized = normalized_directory(selected)?;
    let mut settings = Settings {
        library_directories: vec![normalized.clone()],
        default_library: normalized.clone(),
        language: "english".into(),
    };
    validate(&mut settings, official)?;
    let name = normalized.file_name().and_then(|name| name.to_str());
    let parent = normalized
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str());
    let grandparent = normalized
        .parent()
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .and_then(|name| name.to_str());
    Ok(
        if parent == Some("common") && grandparent == Some("steamapps") {
            normalized
        } else if name == Some("common") && parent == Some("steamapps") {
            normalized.join(app)
        } else if name == Some("steamapps") {
            normalized.join("common").join(app)
        } else {
            normalized.join("steamapps/common").join(app)
        },
    )
}
pub fn load(root: &Path) -> Result<Settings> {
    match crate::service::read_json(&root.join("content-settings.json"))? {
        Some(settings) => Ok(settings),
        None => defaults(),
    }
}
pub fn view(root: &Path) -> Result<Value> {
    let mut value = serde_json::to_value(load(root)?)?;
    value["defaultLanguage"] = json!(defaults()?.language);
    value["languages"] = json!(
        LANGUAGES
            .iter()
            .map(|(id, label)| json!({"id":id,"label":label}))
            .collect::<Vec<_>>()
    );
    Ok(value)
}
pub fn save(root: &Path, payload: Value) -> Result<Value> {
    let mut settings: Settings =
        serde_json::from_value(payload).context("Invalid Steam content preferences")?;
    let official = crate::steam::library_roots(&crate::steam::default_client_roots());
    validate(&mut settings, &official)?;
    crate::service::write_json(&root.join("content-settings.json"), &settings)?;
    view(root)
}
pub fn game_view(root: &Path, app: &str) -> Result<Value> {
    crate::valid_app(app)?;
    let game: GameSettings =
        crate::service::read_json(&root.join(format!("content-game-{app}.json")))?
            .unwrap_or_default();
    if let Some(language) = &game.language {
        valid_language(language)?;
    }
    let installed = crate::discover_cached_library(root)?
        .games
        .into_iter()
        .find(|item| item.app_id == app);
    let available = installed
        .as_ref()
        .map(|item| item.available_languages.clone())
        .unwrap_or_default();
    let effective = game
        .language
        .as_ref()
        .unwrap_or(&load(root)?.language)
        .clone();
    let installed_language = installed
        .as_ref()
        .filter(|item| item.installed && item.managed)
        .map(|item| item.language.as_deref().unwrap_or("english"));
    Ok(
        json!({"effectiveLanguage":effective,"language":game.language,"availableLanguages":available,
        "installedLanguage":installed_language,"requiresDownload":installed_language.is_some_and(|language|language!=effective)}),
    )
}
pub fn save_game(root: &Path, app: &str, language: Value) -> Result<Value> {
    crate::valid_app(app)?;
    let language: Option<String> = serde_json::from_value(language)?;
    if let Some(language) = &language {
        valid_language(language)?;
    }
    crate::service::write_json(
        &root.join(format!("content-game-{app}.json")),
        &GameSettings { language },
    )?;
    game_view(root, app)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn languages_follow_device_locale_without_inventing_unsupported_ids() {
        assert_eq!(locale_language("pt_BR.UTF-8"), "brazilian");
        assert_eq!(locale_language("zh-TW"), "tchinese");
        assert_eq!(locale_language("ar_MY.UTF-8"), "arabic");
        assert_eq!(locale_language("unknown"), "english");
    }
    #[test]
    fn folders_cannot_overlap_official_steam_or_escape_selection() {
        let temp = tempfile::tempdir().unwrap();
        let official = temp.path().join("official");
        let managed = temp.path().join("mygs");
        let mut settings = Settings {
            library_directories: vec![managed.clone()],
            default_library: managed,
            language: "french".into(),
        };
        validate(&mut settings, std::slice::from_ref(&official)).unwrap();
        settings.default_library = official.clone();
        assert!(validate(&mut settings, &[]).is_err());
        settings.library_directories = vec![official.join("nested")];
        settings.default_library = official.join("nested");
        assert!(validate(&mut settings, &[official]).is_err());
    }
    #[test]
    fn explicit_install_requests_cannot_bypass_official_storage_ownership() {
        let temp = tempfile::tempdir().unwrap();
        let official = temp.path().join("official");
        let mygs = temp.path().join("mygs");
        assert!(installation_directory(&official, "620", std::slice::from_ref(&official)).is_err());
        assert!(
            installation_directory(
                &official.join("steamapps/common/620"),
                "620",
                std::slice::from_ref(&official)
            )
            .is_err()
        );
        assert_eq!(
            installation_directory(&mygs, "620", &[]).unwrap(),
            mygs.join("steamapps/common/620")
        );
        assert_eq!(
            installation_directory(&mygs.join("steamapps/common"), "620", &[]).unwrap(),
            mygs.join("steamapps/common/620")
        );
        assert!(!official.exists());
        assert!(!mygs.exists());
    }
    #[test]
    fn per_game_language_inherits_and_can_be_reset_without_touching_installations() {
        let temp = tempfile::tempdir().unwrap();
        let mut settings = defaults().unwrap();
        settings.language = "german".into();
        crate::service::write_json(&temp.path().join("content-settings.json"), &settings).unwrap();
        assert_eq!(
            game_view(temp.path(), "620").unwrap()["effectiveLanguage"],
            "german"
        );
        assert_eq!(
            save_game(temp.path(), "620", json!("french")).unwrap()["effectiveLanguage"],
            "french"
        );
        assert_eq!(
            save_game(temp.path(), "620", Value::Null).unwrap()["effectiveLanguage"],
            "german"
        );
        assert!(save_game(temp.path(), "../620", Value::Null).is_err());
        assert!(save_game(temp.path(), "620", json!("invalid")).is_err());
    }
}
