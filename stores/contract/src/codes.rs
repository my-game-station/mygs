//! The shared error codes of the store contract. Every store returns these and
//! no others: `StoreError::code`, `Blocker::code` and `ReadinessCheck::code` (a readiness
//! check is named by the code it fails with). Codes are kebab-case and name no store.
//!
//! Each code has one category. A `StoreError` or `Blocker` with a code always carries that
//! category; the contract suite checks it on every error a store returns. When a store maps
//! a failure whose category is already fixed (a job error keeps its category, because the
//! job framework retries `temporary` and asks the owner for `account`, `storage` and
//! `integrity`), `fit` keeps the category and falls back to that category's general code.
//!
//! | Code | Category | Meaning |
//! | --- | --- | --- |
//! | `game-unknown` | internal | The game is not in this store's library. |
//! | `game-required` | internal | The action needs a game and none was given. |
//! | `not-installed` | storage | The game, or the copy asked for, is not installed. |
//! | `installation-not-ready` | conflict | The copy is incomplete, is being installed, or needs verification before launch. |
//! | `already-installed` | conflict | The game is installed already. |
//! | `installation-unknown` | internal | No installed copy has this id. |
//! | `installation-changed` | conflict | The installation changed on disk since the library was read. |
//! | `game-folder-missing` | storage | The game's folder is missing; reinstall it. |
//! | `platform-unavailable` | conflict | The game has no build for the platform. |
//! | `source-required` | storage | An import needs the folder to import. |
//! | `route-unknown` | internal | The launch route is not one of this game's routes. |
//! | `job-mismatch` | internal | A job reached a worker of another action, or its payload is not this store's. |
//! | `action-unknown` | unsupported | The store has no such extra action. |
//! | `unsupported` | unsupported | The store does not declare this capability. |
//! | `third-party-store-required` | unsupported | The game installs through another store's launcher. |
//! | `memory-required` | unsupported | The download needs more memory than the store's downloader can use here. |
//! | `remote-install-off` | unsupported | The owner turned off installing from other devices on this host. |
//! | `remote-uninstall-off` | unsupported | The owner turned off removing games from other devices on this host. |
//! | `store-id-invalid` | internal | A store id has another form. |
//! | `signin-required` | account | Sign in (or sign in with the account that owns the game) first. |
//! | `signin-rejected` | account | The store rejected the sign-in answer (password, code or page). |
//! | `signin-expired` | account | The sign-in attempt expired; start again. |
//! | `signin-out-of-order` | account | A sign-in input arrived at the wrong step. |
//! | `method-unavailable` | account | The store does not offer this sign-in method. |
//! | `already-signed-in` | conflict | An account is connected; sign out before connecting another. |
//! | `keyring-locked` | account | The keyring holding the store's credentials is locked or missing. |
//! | `notice-changed` | conflict | The account notice changed; read it again. |
//! | `update-required` | conflict | The installed build must be updated before it launches. |
//! | `update-by-client` | conflict | The store's own client applies this update when the game starts through it. |
//! | `update-still-running` | conflict | MyGS's update of the game still runs; play once it finishes. |
//! | `uninstall-by-client` | conflict | Only the store's own client can uninstall this copy safely (for example its folder is shared with another game). |
//! | `connection-required` | temporary | The store could not be reached; retry. |
//! | `reconnecting` | temporary | The store's session is reconnecting; retry. |
//! | `rate-limited` | temporary | The store asked to wait before the next request; retry later. |
//! | `environment-required` | conflict | The game's runtime environment or store helper is missing or needs review. |
//! | `runtime-required` | conflict | A runtime the game needs (for example anti-cheat) is not set up. |
//! | `standalone-failed` | conflict | The standalone route failed before for this build. |
//! | `close-required` | conflict | Close the store's own client first. |
//! | `client-required` | conflict | The route needs the store's own client, and it is not installed. |
//! | `launcher-required` | conflict | The route needs a launcher extension that is not installed. |
//! | `game-requirement` | conflict | The game itself rules this route out (for example anti-cheat). |
//! | `progress-unknown` | conflict | The host's progress facts for this route are missing. |
//! | `backup-space` | storage | The save backup this route needs does not fit. |
//! | `cloud-conflict` | conflict | Cloud and local progress both changed; the owner chooses. |
//! | `cloud-unavailable` | temporary | Cloud progress did not sync; retry or play without Cloud. |
//! | `busy` | conflict | Another operation holds the game, the account or the sign-in. |
//! | `host-busy` | conflict | Another game or host operation holds the host itself (admission). |
//! | `session-closed` | conflict | A newer connection closed this session. Reconnect to start again. |
//! | `game-waiting` | conflict | A different game is running without a viewer. |
//! | `streamscope-repair` | conflict | Streamscope cannot start on the host: a library it needs is missing. Reinstall MyGS on the host. |
//! | `game-window-never-shown` | temporary | The compositor saw no game window before the startup deadline. |
//! | `game-first-frame-missing` | temporary | The compositor saw the window but presented no game frame before the startup deadline. |
//! | `game-not-started` | temporary | The game never reached its store before the startup deadline. |
//! | `game-on-other-screen` | conflict | The requested game is playing on another device. |
//! | `game-running-elsewhere` | conflict | The requested local game is running for another device. |
//! | `viewers-full` | conflict | The game already has as many screens as the host allows. |
//! | `viewer-format` | conflict | The device cannot show the stream in the first screen's mode and codec. |
//! | `switch-no-picture` | temporary | Play here staged the game on this device, but no picture reached it in time; the game stays on the other screen. |
//! | `takeover-failed` | temporary | Play here for a game on the host's own screen did not reach this device; the game keeps playing on the host. |
//! | `controller-isolation-unavailable` | conflict | The host cannot hide its own controllers from a streamed game (user namespaces off). |
//! | `stream-decoder-unavailable` | unsupported | The receiver cannot decode the requested picture mode. |
//! | `stream-encoder-unavailable` | unsupported | The host cannot encode the requested picture mode. |
//! | `hdr-display-unavailable` | unsupported | The display cannot present HDR. |
//! | `hdr-capture-unavailable` | unsupported | The selected capture route cannot stream HDR. |
//! | `hdr-source-unavailable` | unsupported | The source did not provide HDR video. |
//! | `stream-resume-mismatch` | conflict | The receiver requested a different mode from the running game. |
//! | `extension-unknown` | internal | No installed extension has this id. |
//! | `extension-disabled` | conflict | The extension is disabled. |
//! | `extension-unavailable` | temporary | The extension's adapter cannot be reached or did not answer; retry. |
//! | `extension-id-taken` | conflict | The extension id is reserved or another repository already uses it. |
//! | `release-missing` | unsupported | No release at this address (no stable one, or none for the named tag) and no source build. |
//! | `release-changed` | conflict | The release is not the one that was shown: another commit, tag or test release mark. |
//! | `release-package-missing` | unsupported | A release has no package for this machine, and there is no source build. |
//! | `extension-manifest-missing` | unsupported | The release has neither myextension.toml nor recomplauncher.json. |
//! | `release-checksum-missing` | integrity | A release asset has no checksum file, SHA256SUMS entry or digest. |
//! | `release-checksum-mismatch` | integrity | The downloaded release asset does not match its checksum. |
//! | `release-archive-unsafe` | integrity | The release archive is damaged, too large or holds something unsafe. |
//! | `recomp-file-missing` | integrity | The release archive has no recomplauncher.json at its root. |
//! | `recomp-file-changed` | integrity | The release's recomplauncher.json differs from the inspected one. |
//! | `recomp-appimage-refused` | integrity | The release's AppImage is damaged, unsafe or of an unsupported type. |
//! | `recomp-files-kept` | conflict | A removed recomp's files are here and not certainly this one's; the install is refused to protect them. |
//! | `recomp-folder-taken` | conflict | The recomp's game folder belongs to something else or is a link. |
//! | `recomp-rollback-unsupported` | unsupported | Rolling back a recomp is not supported yet. |
//! | `saves-not-found` | conflict | The picked folder holds no saves of this game. |
//! | `saves-changed` | conflict | The saves are not the ones the owner was shown; check them again. |
//! | `saves-unsafe` | conflict | A link is in the way of the picked or the present saves. |
//! | `saves-too-large` | conflict | The picked saves are larger than the save backup limit. |
//! | `saves-setup-first` | conflict | The game needs its setup before saves can be brought over. |
//! | `input-wrong-type` | conflict | A picked file's extension is not one the input lists. |
//! | `input-wrong-copy` | conflict | A picked game copy is not the build the game expects. |
//! | `input-invalid` | conflict | An extension job refused an input. |
//! | `input-not-nup` | conflict | A picked file is not a .nup package. |
//! | `input-unreadable` | conflict | A picked file or folder cannot be read. |
//! | `recomp-required-option` | conflict | A setup option the game needs (a licensed one) is not accepted yet. |
//! | `recomp-no-linux-build` | unsupported | The recomp has no Linux build to run. |
//! | `store-id-reserved` | conflict | The id belongs to a store built into MyGS; no extension may use it. |
//! | `store-not-added` | conflict | The built-in store is not added on this host; add it in Settings first. |
//! | `store-always-added` | conflict | Steam, Epic, GOG and Amazon are always available and cannot be removed. |
//! | `store-support-required` | conflict | The store's support is not downloaded yet; a sign-in asks to download it first. |
//! | `store-support-failed` | conflict | The store's support download failed; the host has posted why. |
//! | `item-unknown` | internal | The page has no such item, or the item is not of that section or kind. |
//! | `value-invalid` | internal | A value does not fit its item. |
//! | `page-stale` | conflict | The page section changed since it was read; read it again. |
//! | `ask-unknown` | internal | The host has no such question. |
//! | `ask-answered` | conflict | The question was answered already, or its time is over. |
//! | `ask-changed` | conflict | The question changed since it was read; read it again. |
//! | `ask-limit` | conflict | Too many questions of this kind are waiting. |
//! | `own-request` | unsupported | A device cannot approve what it asked for itself. |
//! | `choice-not-offered` | internal | The answer is not a choice this device was offered. |
//! | `game-running` | conflict | The game is running; settings change after it closes. |
//! | `layout-limit` | conflict | The game has as many controller layouts as the host keeps; delete one first. |
//! | `owner-only` | unsupported | Only the host's owner can change this. |
//! | `device-not-allowed` | unsupported | The owner does not allow this device to do that here. |
//! | `removed` | unsupported | This device was removed from the group; it is alone again. |
//! | `not-member` | unsupported | This device is not in the host's group. |
//! | `rejected` | conflict | A group member rejected the join request; ask again in ten minutes. |
//! | `wrong-pick` | conflict | The member picked other digits than this device showed; ask again in ten minutes. |
//! | `expired` | temporary | Nobody answered the join request in time. |
//! | `full` | conflict | The group has its most devices (32). |
//! | `wait` | temporary | Too many join tries; ask again after `wait_secs`. |
//! | `waiting` | conflict | This device already has a join request waiting. |
//! | `settled` | conflict | Another member already answered this join request. |
//! | `action-failed` | conflict | The extension could not do it (its sentence is the message). |
//! | `storage` | storage | General storage failure (space, permissions). |
//! | `storage-full` | storage | The chosen folder has not enough free space. |
//! | `integrity` | integrity | General integrity failure (files failed verification). |
//! | `cancelled` | cancelled | The operation was cancelled. |
//! | `conflict` | conflict | General conflict with the current state. |
//! | `store-failed` | internal | Any other failure of the store. |
//! | `invalid-request` | internal | The request names a value the operation cannot take (for example a Move into the game's own folder). |
//! | `job-unknown` | internal | No job has this id. |
//! | `job-active` | conflict | This job is already running. |
//! | `job-blocks-launch` | conflict | A job of this game must finish before it starts. |
//! | `build-incomplete` | integrity | A job exited successfully without leaving its declared done files. |
//! | `generated-changed` | integrity | Game files a job built have changed; build them again. |
//! | `not-playing` | conflict | No game is running in this session. |
//! | `live-refused` | conflict | Part of the session cannot change this while playing; it applies at the next start. |
//! | `live-timeout` | temporary | The game did not answer in time; nothing changed. |
//! | `native-capture-unavailable` | unsupported | Retired capture error. Kept as a wire code for older devices. |
//! | `install-script-failed` | conflict | A first-run step of the game's install script did not finish; retrying the launch runs it again. |
//! | `invalid-launch-action` | internal | The launch action is not one this game offers. |
use crate::error::{ErrorCategory, StoreError};

macro_rules! codes {
    ($($name:ident = $code:literal, $category:ident;)*) => {
        $(pub const $name: &str = $code;)*

        /// Every code, in the order of the table above.
        pub const ALL: &[&str] = &[$($name),*];

        /// The category of `code`, or `None` for a word that is not a contract code.
        pub fn category(code: &str) -> Option<ErrorCategory> {
            match code {
                $($code => Some(ErrorCategory::$category),)*
                _ => None,
            }
        }
    };
}

codes! {
    GAME_UNKNOWN = "game-unknown", Internal;
    GAME_REQUIRED = "game-required", Internal;
    NOT_INSTALLED = "not-installed", Storage;
    INSTALLATION_NOT_READY = "installation-not-ready", Conflict;
    ALREADY_INSTALLED = "already-installed", Conflict;
    INSTALLATION_UNKNOWN = "installation-unknown", Internal;
    INSTALLATION_CHANGED = "installation-changed", Conflict;
    GAME_FOLDER_MISSING = "game-folder-missing", Storage;
    PLATFORM_UNAVAILABLE = "platform-unavailable", Conflict;
    SOURCE_REQUIRED = "source-required", Storage;
    ROUTE_UNKNOWN = "route-unknown", Internal;
    JOB_MISMATCH = "job-mismatch", Internal;
    ACTION_UNKNOWN = "action-unknown", Unsupported;
    UNSUPPORTED = "unsupported", Unsupported;
    THIRD_PARTY_STORE_REQUIRED = "third-party-store-required", Unsupported;
    MEMORY_REQUIRED = "memory-required", Unsupported;
    REMOTE_INSTALL_OFF = "remote-install-off", Unsupported;
    REMOTE_UNINSTALL_OFF = "remote-uninstall-off", Unsupported;
    STORE_ID_INVALID = "store-id-invalid", Internal;
    SIGNIN_REQUIRED = "signin-required", Account;
    SIGNIN_REJECTED = "signin-rejected", Account;
    SIGNIN_EXPIRED = "signin-expired", Account;
    SIGNIN_OUT_OF_ORDER = "signin-out-of-order", Account;
    METHOD_UNAVAILABLE = "method-unavailable", Account;
    ALREADY_SIGNED_IN = "already-signed-in", Conflict;
    KEYRING_LOCKED = "keyring-locked", Account;
    NOTICE_CHANGED = "notice-changed", Conflict;
    UPDATE_REQUIRED = "update-required", Conflict;
    UPDATE_BY_CLIENT = "update-by-client", Conflict;
    UPDATE_STILL_RUNNING = "update-still-running", Conflict;
    UNINSTALL_BY_CLIENT = "uninstall-by-client", Conflict;
    CONNECTION_REQUIRED = "connection-required", Temporary;
    RECONNECTING = "reconnecting", Temporary;
    RATE_LIMITED = "rate-limited", Temporary;
    ENVIRONMENT_REQUIRED = "environment-required", Conflict;
    RUNTIME_REQUIRED = "runtime-required", Conflict;
    STANDALONE_FAILED = "standalone-failed", Conflict;
    CLOSE_REQUIRED = "close-required", Conflict;
    CLIENT_REQUIRED = "client-required", Conflict;
    LAUNCHER_REQUIRED = "launcher-required", Conflict;
    GAME_REQUIREMENT = "game-requirement", Conflict;
    PROGRESS_UNKNOWN = "progress-unknown", Conflict;
    BACKUP_SPACE = "backup-space", Storage;
    CLOUD_CONFLICT = "cloud-conflict", Conflict;
    CLOUD_UNAVAILABLE = "cloud-unavailable", Temporary;
    BUSY = "busy", Conflict;
    HOST_BUSY = "host-busy", Conflict;
    SESSION_CLOSED = "session-closed", Conflict;
    GAME_WAITING = "game-waiting", Conflict;
    STREAMSCOPE_REPAIR = "streamscope-repair", Conflict;
    GAME_WINDOW_NEVER_SHOWN = "game-window-never-shown", Temporary;
    GAME_FIRST_FRAME_MISSING = "game-first-frame-missing", Temporary;
    GAME_NOT_STARTED = "game-not-started", Temporary;
    GAME_ON_OTHER_SCREEN = "game-on-other-screen", Conflict;
    GAME_RUNNING_ELSEWHERE = "game-running-elsewhere", Conflict;
    VIEWERS_FULL = "viewers-full", Conflict;
    VIEWER_FORMAT = "viewer-format", Conflict;
    SWITCH_NO_PICTURE = "switch-no-picture", Temporary;
    TAKEOVER_FAILED = "takeover-failed", Temporary;
    CONTROLLER_ISOLATION_UNAVAILABLE = "controller-isolation-unavailable", Conflict;
    STREAM_DECODER_UNAVAILABLE = "stream-decoder-unavailable", Unsupported;
    STREAM_ENCODER_UNAVAILABLE = "stream-encoder-unavailable", Unsupported;
    HDR_DISPLAY_UNAVAILABLE = "hdr-display-unavailable", Unsupported;
    HDR_CAPTURE_UNAVAILABLE = "hdr-capture-unavailable", Unsupported;
    HDR_SOURCE_UNAVAILABLE = "hdr-source-unavailable", Unsupported;
    STREAM_RESUME_MISMATCH = "stream-resume-mismatch", Conflict;
    EXTENSION_UNKNOWN = "extension-unknown", Internal;
    EXTENSION_DISABLED = "extension-disabled", Conflict;
    EXTENSION_UNAVAILABLE = "extension-unavailable", Temporary;
    EXTENSION_ID_TAKEN = "extension-id-taken", Conflict;
    RELEASE_MISSING = "release-missing", Unsupported;
    RELEASE_CHANGED = "release-changed", Conflict;
    RELEASE_PACKAGE_MISSING = "release-package-missing", Unsupported;
    EXTENSION_MANIFEST_MISSING = "extension-manifest-missing", Unsupported;
    RELEASE_CHECKSUM_MISSING = "release-checksum-missing", Integrity;
    RELEASE_CHECKSUM_MISMATCH = "release-checksum-mismatch", Integrity;
    RELEASE_ARCHIVE_UNSAFE = "release-archive-unsafe", Integrity;
    RECOMP_FILE_MISSING = "recomp-file-missing", Integrity;
    RECOMP_FILE_CHANGED = "recomp-file-changed", Integrity;
    RECOMP_APPIMAGE_REFUSED = "recomp-appimage-refused", Integrity;
    RECOMP_FILES_KEPT = "recomp-files-kept", Conflict;
    RECOMP_FOLDER_TAKEN = "recomp-folder-taken", Conflict;
    RECOMP_ROLLBACK_UNSUPPORTED = "recomp-rollback-unsupported", Unsupported;
    SAVES_NOT_FOUND = "saves-not-found", Conflict;
    SAVES_CHANGED = "saves-changed", Conflict;
    SAVES_UNSAFE = "saves-unsafe", Conflict;
    SAVES_TOO_LARGE = "saves-too-large", Conflict;
    SAVES_SETUP_FIRST = "saves-setup-first", Conflict;
    INPUT_WRONG_TYPE = "input-wrong-type", Conflict;
    INPUT_WRONG_COPY = "input-wrong-copy", Conflict;
    INPUT_INVALID = "input-invalid", Conflict;
    INPUT_NOT_NUP = "input-not-nup", Conflict;
    INPUT_UNREADABLE = "input-unreadable", Conflict;
    RECOMP_REQUIRED_OPTION = "recomp-required-option", Conflict;
    RECOMP_NO_LINUX_BUILD = "recomp-no-linux-build", Unsupported;
    STORE_ID_RESERVED = "store-id-reserved", Conflict;
    STORE_NOT_ADDED = "store-not-added", Conflict;
    STORE_ALWAYS_ADDED = "store-always-added", Conflict;
    STORE_SUPPORT_REQUIRED = "store-support-required", Conflict;
    STORE_SUPPORT_FAILED = "store-support-failed", Conflict;
    ITEM_UNKNOWN = "item-unknown", Internal;
    VALUE_INVALID = "value-invalid", Internal;
    PAGE_STALE = "page-stale", Conflict;
    ASK_UNKNOWN = "ask-unknown", Internal;
    ASK_ANSWERED = "ask-answered", Conflict;
    ASK_CHANGED = "ask-changed", Conflict;
    ASK_LIMIT = "ask-limit", Conflict;
    OWN_REQUEST = "own-request", Unsupported;
    CHOICE_NOT_OFFERED = "choice-not-offered", Internal;
    GAME_RUNNING = "game-running", Conflict;
    LAYOUT_LIMIT = "layout-limit", Conflict;
    OWNER_ONLY = "owner-only", Unsupported;
    DEVICE_NOT_ALLOWED = "device-not-allowed", Unsupported;
    REMOVED = "removed", Unsupported;
    NOT_MEMBER = "not-member", Unsupported;
    REJECTED = "rejected", Conflict;
    WRONG_PICK = "wrong-pick", Conflict;
    EXPIRED = "expired", Temporary;
    GROUP_FULL = "full", Conflict;
    WAIT = "wait", Temporary;
    WAITING = "waiting", Conflict;
    SETTLED = "settled", Conflict;
    ACTION_FAILED = "action-failed", Conflict;
    STORAGE = "storage", Storage;
    STORAGE_FULL = "storage-full", Storage;
    INTEGRITY = "integrity", Integrity;
    CANCELLED = "cancelled", Cancelled;
    CONFLICT = "conflict", Conflict;
    STORE_FAILED = "store-failed", Internal;
    INVALID_REQUEST = "invalid-request", Internal;
    JOB_UNKNOWN = "job-unknown", Internal;
    JOB_ACTIVE = "job-active", Conflict;
    JOB_BLOCKS_LAUNCH = "job-blocks-launch", Conflict;
    BUILD_INCOMPLETE = "build-incomplete", Integrity;
    GENERATED_CHANGED = "generated-changed", Integrity;
    NOT_PLAYING = "not-playing", Conflict;
    LIVE_REFUSED = "live-refused", Conflict;
    LIVE_TIMEOUT = "live-timeout", Temporary;
    NATIVE_CAPTURE_UNAVAILABLE = "native-capture-unavailable", Unsupported;
    INSTALL_SCRIPT_FAILED = "install-script-failed", Conflict;
    INVALID_LAUNCH_ACTION = "invalid-launch-action", Internal;
}

/// The general code of a category, for a failure no specific code describes.
pub fn fallback(category: ErrorCategory) -> &'static str {
    match category {
        ErrorCategory::Temporary => CONNECTION_REQUIRED,
        ErrorCategory::Account => SIGNIN_REQUIRED,
        ErrorCategory::Storage => STORAGE,
        ErrorCategory::Integrity => INTEGRITY,
        ErrorCategory::Unsupported => UNSUPPORTED,
        ErrorCategory::Conflict => CONFLICT,
        ErrorCategory::Cancelled => CANCELLED,
        ErrorCategory::Internal => STORE_FAILED,
    }
}

/// `code` when it belongs to `category`, otherwise the category's general code. For
/// failures whose category is fixed elsewhere (job errors).
pub fn fit(code: &'static str, category: ErrorCategory) -> &'static str {
    if self::category(code) == Some(category) {
        code
    } else {
        fallback(category)
    }
}

/// Checks that an error uses a contract code with its documented category.
pub fn check(error: &StoreError) -> Result<(), String> {
    check_pair(&error.code, error.category)
}

/// Checks a code and category pair (an error's or a blocker's).
pub fn check_pair(code: &str, category: ErrorCategory) -> Result<(), String> {
    match self::category(code) {
        None => Err(format!("{code} is not a contract code")),
        Some(documented) if documented != category => Err(format!(
            "{code} is {category:?}, documented as {documented:?}"
        )),
        Some(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_required_is_a_conflict() {
        assert_eq!(category("launcher-required"), Some(ErrorCategory::Conflict));
    }

    #[test]
    fn take_over_refusal_codes_are_conflicts() {
        for code in [
            "game-waiting",
            "game-on-other-screen",
            "game-running-elsewhere",
        ] {
            assert_eq!(category(code), Some(ErrorCategory::Conflict), "{code}");
        }
    }

    fn category_word(category: ErrorCategory) -> String {
        serde_json::to_value(category)
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn the_documented_table_lists_every_code_with_its_category() {
        let rows: Vec<(String, String)> = include_str!("codes.rs")
            .lines()
            .filter_map(|line| line.strip_prefix("//! | `"))
            .map(|row| {
                let (code, rest) = row.split_once("` | ").unwrap();
                let category = rest.split(" |").next().unwrap();
                (code.to_owned(), category.to_owned())
            })
            .collect();
        let listed: Vec<String> = ALL
            .iter()
            .map(|code| {
                assert!(
                    code.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'),
                    "{code} is not kebab-case"
                );
                (*code).to_owned()
            })
            .collect();
        assert_eq!(
            rows.iter().map(|(c, _)| c.clone()).collect::<Vec<_>>(),
            listed
        );
        for (code, word) in rows {
            assert_eq!(category_word(category(&code).unwrap()), word, "{code}");
        }
    }

    #[test]
    fn page_codes_have_their_categories() {
        use ErrorCategory::*;
        for (code, want) in [
            ("extension-unknown", Internal),
            ("extension-disabled", Conflict),
            ("extension-unavailable", Temporary),
            ("item-unknown", Internal),
            ("value-invalid", Internal),
            ("page-stale", Conflict),
            ("layout-limit", Conflict),
            ("game-running", Conflict),
            ("owner-only", Unsupported),
            ("action-failed", Conflict),
        ] {
            assert_eq!(category(code), Some(want), "{code}");
        }
    }

    #[test]
    fn job_and_live_codes_have_their_categories() {
        use ErrorCategory::*;
        for (code, want) in [
            ("job-unknown", Internal),
            ("job-active", Conflict),
            ("job-blocks-launch", Conflict),
            ("build-incomplete", Integrity),
            ("generated-changed", Integrity),
            ("not-playing", Conflict),
            ("live-refused", Conflict),
            ("live-timeout", Temporary),
            ("native-capture-unavailable", Unsupported),
            ("install-script-failed", Conflict),
            ("invalid-launch-action", Internal),
        ] {
            assert_eq!(category(code), Some(want), "{code}");
        }
        assert_eq!(
            &ALL[ALL.len() - 11..],
            &[
                JOB_UNKNOWN,
                JOB_ACTIVE,
                JOB_BLOCKS_LAUNCH,
                BUILD_INCOMPLETE,
                GENERATED_CHANGED,
                NOT_PLAYING,
                LIVE_REFUSED,
                LIVE_TIMEOUT,
                NATIVE_CAPTURE_UNAVAILABLE,
                INSTALL_SCRIPT_FAILED,
                INVALID_LAUNCH_ACTION
            ]
        );
    }

    #[test]
    fn codes_name_no_store() {
        for code in ALL {
            for store in ["steam", "epic", "legendary", "gog"] {
                assert!(!code.contains(store), "{code}");
            }
        }
    }

    #[test]
    fn fallbacks_and_fits_keep_the_category() {
        for category in [
            ErrorCategory::Temporary,
            ErrorCategory::Account,
            ErrorCategory::Storage,
            ErrorCategory::Integrity,
            ErrorCategory::Unsupported,
            ErrorCategory::Conflict,
            ErrorCategory::Cancelled,
            ErrorCategory::Internal,
        ] {
            assert_eq!(super::category(fallback(category)), Some(category));
            assert_eq!(super::category(fit(BUSY, category)), Some(category));
        }
        assert_eq!(fit(BUSY, ErrorCategory::Conflict), BUSY);
        assert_eq!(fit(BUSY, ErrorCategory::Internal), STORE_FAILED);
    }

    #[test]
    fn checks_name_unknown_codes_and_wrong_categories() {
        assert!(check_pair(BUSY, ErrorCategory::Conflict).is_ok());
        assert_eq!(
            check_pair(BUSY, ErrorCategory::Temporary).unwrap_err(),
            "busy is Temporary, documented as Conflict"
        );
        assert!(check_pair("steam-failed", ErrorCategory::Internal).is_err());
    }
}
