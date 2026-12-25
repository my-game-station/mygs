//! Account state and sign-in steps. Stored credentials stay inside the store;
//! only what the owner types passes through here, wrapped in `Secret`.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountState {
    SignedOut,
    Connected,
    /// Needs sign-in again.
    Expired,
    /// The session is usable offline.
    Offline,
    /// The account cannot be read now (for example no Secret Service).
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub state: AccountState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    /// One short line on what blocks the account (for example a locked keyring).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// When the library was last synced from the store (Unix seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synced_at: Option<u64>,
    /// The store is cooling down or reconnecting by itself; the card says "Waiting for Steam".
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waiting: bool,
}

impl Account {
    pub fn signed_out() -> Self {
        Self {
            state: AccountState::SignedOut,
            name: None,
            avatar: None,
            message: None,
            synced_at: None,
            waiting: false,
        }
    }
}

/// A link the client shows with a notice (for example the store's agreement).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub label: String,
    pub url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeKind {
    Email,
    Authenticator,
    Device,
    /// Shown by a page the owner opened in their own browser (the step's `link`).
    Browser,
}

/// A way to sign in the owner can choose between.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignInMethod {
    Qr,
    Password,
    WebPage,
    /// The store's page in the owner's own browser, then a `Code` step with its `link`: for
    /// pages a guarded window cannot pass.
    Browser,
    /// The store's page in an installed browser the client drives; it reads the code itself
    /// (`SignInStep::BrowserCapture`).
    BrowserCapture,
}

/// Where a sign-in web page may go, as data, so the client's navigation guard does not know
/// any store. Local and private hosts, credentials in URLs and non-HTTPS schemes other than
/// `about:blank` are always refused by the client.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WebNavigation {
    /// Exact HTTPS origins the page may navigate to (`https://host`, port 443).
    pub allowed_origins: Vec<String>,
    /// Any public HTTPS host is allowed too, for sign-in providers that redirect through
    /// further domains.
    pub public_https: bool,
    /// Domains (exact or any subdomain) a `window.open` may show as a provider popup.
    pub popup_domains: Vec<String>,
}

/// A QR payload. It is a live sign-in token, so `Debug` never shows it; it is serialized
/// for the client only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct QrPayload(pub String);

impl std::fmt::Debug for QrPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("QrPayload(..)")
    }
}

/// What the client shows next. The client renders it and sends the owner's answer back as a
/// `SignInInput`.
///
/// A typical password flow: `Notice` (once per notice version), `Choose`, `Password`, then a
/// `Code` or a `Waiting` confirmation, then `Done`. A QR flow: `Choose`, `Qr` (polled with
/// `Continue`), often a `Waiting` confirmation in the store's app, then `Done`. A web flow:
/// `WebPage`, then `Done`. A browser flow: `Choose`, `Code` with a `link`, `Waiting`, `Done`.
/// A browser capture flow: `Choose`, `BrowserCapture`, then the client answers `Code` with the
/// captured value, `Waiting`, `Done`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum SignInStep {
    /// A notice the owner must accept before signing in (consent). Answer with
    /// `Accept { version }`; a store asks again only when `version` changes.
    Notice {
        text: String,
        version: String,
        /// Shown under the text; opened in the owner's browser.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        link: Option<Link>,
    },
    /// Pick one of `methods`; answer with `Choose { method }`. `Choose` stays valid at any
    /// later step of the same sign-in, so the owner can switch method mid-flow.
    Choose {
        methods: Vec<SignInMethod>,
    },
    /// Open `url` in a guarded window; the page finishes at an address starting with
    /// `finish_prefix`, which the client returns as `WebPage { finish_url }`.
    WebPage {
        url: String,
        finish_prefix: String,
        navigation: WebNavigation,
    },
    /// Open `url` in an installed browser the client drives; the first response whose address
    /// starts with `finish_prefix` is JSON whose string `field` the client returns as
    /// `Code { code }`. The owner's browser is not guarded, so there is no navigation list.
    BrowserCapture {
        url: String,
        finish_prefix: String,
        field: String,
    },
    /// Show `payload` as a QR code until `expires_at` (Unix seconds); poll with `Continue`.
    Qr {
        payload: QrPayload,
        expires_at: Option<u64>,
        /// The same sign-in as a page the client opens in the owner's browser on this
        /// device, for an owner without a phone at hand.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        link: Option<Link>,
    },
    Password {
        username: Option<String>,
    },
    Code {
        kind: CodeKind,
        /// Where the code went (for example a masked email address).
        hint: Option<String>,
        /// The sentence that asks for the code, in the store's words.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt: Option<String>,
        /// The code field's label, in the store's words.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        /// A page the client opens in the owner's browser; the code is what that page shows.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        link: Option<Link>,
    },
    /// The store waits on something outside MyGS (a confirmation in the store's app or email).
    /// Show `message` and poll with `Continue`.
    Waiting {
        message: String,
    },
    /// Sign-in ended: `account` is connected after success and unchanged after `Cancel`.
    Done {
        account: Account,
    },
}

impl SignInStep {
    /// The step's name only, safe for logs and test failures.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Notice { .. } => "notice",
            Self::Choose { .. } => "choose",
            Self::WebPage { .. } => "web_page",
            Self::BrowserCapture { .. } => "browser_capture",
            Self::Qr { .. } => "qr",
            Self::Password { .. } => "password",
            Self::Code { .. } => "code",
            Self::Waiting { .. } => "waiting",
            Self::Done { .. } => "done",
        }
    }
}

/// Text the owner typed or a sign-in page returned. It is never printed or serialized, and a
/// malformed value is never echoed in a parse error.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

struct SecretVisitor;

impl SecretVisitor {
    fn refuse<E: serde::de::Error, T>() -> Result<T, E> {
        Err(E::custom("expected text for a secret value"))
    }
}

impl serde::de::Visitor<'_> for SecretVisitor {
    type Value = Secret;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("text")
    }
    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Secret, E> {
        Ok(Secret(v.to_owned()))
    }
    fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Secret, E> {
        Ok(Secret(v))
    }
    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Secret, E> {
        Self::refuse()
    }
    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Secret, E> {
        Self::refuse()
    }
    fn visit_i128<E: serde::de::Error>(self, _: i128) -> Result<Secret, E> {
        Self::refuse()
    }
    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Secret, E> {
        Self::refuse()
    }
    fn visit_u128<E: serde::de::Error>(self, _: u128) -> Result<Secret, E> {
        Self::refuse()
    }
    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Secret, E> {
        Self::refuse()
    }
    fn visit_char<E: serde::de::Error>(self, _: char) -> Result<Secret, E> {
        Self::refuse()
    }
    fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<Secret, E> {
        Self::refuse()
    }
}

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(SecretVisitor)
    }
}

/// The owner's answer to the current step.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "input", rename_all = "snake_case")]
pub enum SignInInput {
    /// Begin a new sign-in; any earlier one is dropped.
    Start,
    /// Accept the notice of this version.
    Accept {
        version: String,
    },
    /// Answers a `Choose` step. Also valid at any later step of a sign-in in progress
    /// (`Password`, `Code`, `Qr`, `Waiting`): the store drops the attempt in progress and
    /// starts the chosen method.
    Choose {
        method: SignInMethod,
    },
    /// The address the web page finished at.
    WebPage {
        finish_url: Secret,
    },
    /// Poll: valid on any `Waiting` step and on `Qr`, including the confirmation that follows
    /// a scanned QR code.
    Continue,
    Password {
        username: String,
        password: Secret,
    },
    Code {
        code: Secret,
    },
    /// Stop signing in; the account returns to its earlier state.
    Cancel,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_never_print() {
        let input = SignInInput::Password {
            username: "owner".into(),
            password: Secret::new("hunter2"),
        };
        assert!(!format!("{input:?}").contains("hunter2"));
        let parsed: SignInInput =
            serde_json::from_str(r#"{"input":"code","code":"123456"}"#).unwrap();
        assert_eq!(
            parsed,
            SignInInput::Code {
                code: Secret::new("123456")
            }
        );
    }

    #[test]
    fn malformed_secrets_are_not_echoed() {
        let error = serde_json::from_str::<SignInInput>(r#"{"input":"code","code":918273}"#)
            .unwrap_err()
            .to_string();
        assert!(!error.contains("918273"), "{error}");
        let error = serde_json::from_str::<Secret>("true")
            .unwrap_err()
            .to_string();
        assert!(!error.contains("true"), "{error}");
    }

    #[test]
    fn qr_payloads_never_print() {
        let step = SignInStep::Qr {
            payload: QrPayload("https://example.test/q/live-token".into()),
            expires_at: Some(5),
            link: None,
        };
        assert!(!format!("{step:?}").contains("live-token"));
        assert_eq!(step.kind(), "qr");
        let json = serde_json::to_value(&step).unwrap();
        assert_eq!(json["payload"], "https://example.test/q/live-token");
        assert!(json.get("link").is_none());
        let older: SignInStep = serde_json::from_value(
            serde_json::json!({"step": "qr", "payload": "x", "expires_at": null}),
        )
        .unwrap();
        assert!(matches!(older, SignInStep::Qr { link: None, .. }));
    }

    #[test]
    fn a_browser_code_step_carries_its_link_and_older_code_steps_have_none() {
        let method: SignInMethod = serde_json::from_value(serde_json::json!("browser")).unwrap();
        assert_eq!(method, SignInMethod::Browser);
        let step = SignInStep::Code {
            kind: CodeKind::Browser,
            hint: None,
            prompt: None,
            label: None,
            link: Some(Link {
                label: "Open".into(),
                url: "https://example.test/sign-in".into(),
            }),
        };
        let json = serde_json::to_value(&step).unwrap();
        assert_eq!(json["kind"], "browser");
        assert_eq!(json["link"]["url"], "https://example.test/sign-in");
        let older: SignInStep = serde_json::from_value(
            serde_json::json!({"step": "code", "kind": "email", "hint": null}),
        )
        .unwrap();
        assert!(matches!(older, SignInStep::Code { link: None, .. }));
    }

    #[test]
    fn a_browser_capture_step_names_its_page_prefix_and_field() {
        let method: SignInMethod =
            serde_json::from_value(serde_json::json!("browser_capture")).unwrap();
        assert_eq!(method, SignInMethod::BrowserCapture);
        let step = SignInStep::BrowserCapture {
            url: "https://example.test/sign-in".into(),
            finish_prefix: "https://example.test/done?client=1".into(),
            field: "code".into(),
        };
        assert_eq!(step.kind(), "browser_capture");
        assert_eq!(
            serde_json::to_value(&step).unwrap(),
            serde_json::json!({"step": "browser_capture", "url": "https://example.test/sign-in",
                "finish_prefix": "https://example.test/done?client=1", "field": "code"})
        );
    }

    #[test]
    fn states_use_the_spec_words() {
        for (state, word) in [
            (AccountState::SignedOut, "signed_out"),
            (AccountState::Connected, "connected"),
            (AccountState::Expired, "expired"),
            (AccountState::Offline, "offline"),
            (AccountState::Unavailable, "unavailable"),
        ] {
            assert_eq!(serde_json::to_value(state).unwrap(), word);
        }
    }

    #[test]
    fn waiting_is_written_only_when_true() {
        let mut account = Account::signed_out();
        assert!(
            serde_json::to_value(&account)
                .unwrap()
                .get("waiting")
                .is_none()
        );
        account.waiting = true;
        let value = serde_json::to_value(&account).unwrap();
        assert_eq!(value["waiting"], true);
        let older: Account =
            serde_json::from_value(serde_json::json!({"state": "connected"})).unwrap();
        assert!(!older.waiting);
    }
}
