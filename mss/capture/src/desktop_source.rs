//! Desktop source: the host's own screen through the XDG ScreenCast
//! portal, which hands out a PipeWire node on KDE, GNOME and wlroots alike.
//!
//! The portal asks the person at the host once; the restore token it returns lets the next
//! session start without the dialog. A token is good for one use: every start returns the
//! token for the next one. The caller stores it (the host keeps it in a private state file).
//!
//! Frames carry receive-time stamps: a desktop compositor's producer clock is not verified
//! the way the private Gamescope's is.
use anyhow::{Context, Result};
use gio::glib;
use std::os::fd::{AsRawFd, OwnedFd};

/// Why a desktop capture did not start. The code is stable; the detail is for the log.
#[derive(Debug)]
pub enum DesktopError {
    /// The person at the host closed or refused the portal dialog.
    Denied,
    /// No portal, no screen, or the portal answered something unusable.
    Unavailable(String),
}
impl DesktopError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Denied => "desktop-capture-denied",
            Self::Unavailable(_) => "desktop-capture-unavailable",
        }
    }
}
impl std::fmt::Display for DesktopError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Denied => f.write_str("desktop capture was refused at the host"),
            Self::Unavailable(detail) => write!(f, "desktop capture unavailable: {detail}"),
        }
    }
}
impl std::error::Error for DesktopError {}
fn unavailable(detail: impl std::fmt::Display) -> DesktopError {
    DesktopError::Unavailable(detail.to_string())
}

/// One screen the portal agreed to share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalStream {
    pub node_id: u32,
    pub size: Option<(u32, u32)>,
}
/// The portal's answer to `Start`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PortalStart {
    pub streams: Vec<PortalStream>,
    pub restore_token: Option<String>,
}

/// The four ScreenCast calls, so the negotiation is tested against a fake portal.
pub trait ScreenCastPortal {
    fn create_session(&mut self) -> Result<String, DesktopError>;
    /// One monitor, cursor drawn into the frame, permission kept until revoked.
    fn select_sources(
        &mut self,
        session: &str,
        restore_token: Option<&str>,
    ) -> Result<(), DesktopError>;
    fn start(&mut self, session: &str) -> Result<PortalStart, DesktopError>;
    fn open_pipewire_remote(&mut self, session: &str) -> Result<OwnedFd, DesktopError>;
}

/// A negotiated screen: the PipeWire connection that may see it and its node.
#[derive(Debug)]
pub struct DesktopStream {
    fd: OwnedFd,
    pub node_id: u32,
    pub size: Option<(u32, u32)>,
    /// Store this for the next start; `None` when the portal keeps no permission.
    pub restore_token: Option<String>,
}
impl DesktopStream {
    /// The capture pipeline's source: the portal's connection and node, stamped on receipt.
    pub(crate) fn element(&self) -> Result<gst::Element> {
        gst::ElementFactory::make("pipewiresrc")
            .name("video_source")
            .property("fd", self.fd.as_raw_fd())
            .property("path", self.node_id.to_string())
            .property("do-timestamp", true)
            .property_from_str("keepalive-time", "1000")
            .build()
            .context("pipewiresrc (GStreamer PipeWire plugin) is missing")
    }
}

/// Runs the portal conversation and returns the first shared screen.
pub fn negotiate(
    portal: &mut dyn ScreenCastPortal,
    restore_token: Option<&str>,
) -> Result<DesktopStream, DesktopError> {
    let session = portal.create_session()?;
    portal.select_sources(&session, restore_token.filter(|token| !token.is_empty()))?;
    let started = portal.start(&session)?;
    let stream = started
        .streams
        .into_iter()
        .next()
        .ok_or_else(|| unavailable("the portal shared no screen"))?;
    let fd = portal.open_pipewire_remote(&session)?;
    Ok(DesktopStream {
        fd,
        node_id: stream.node_id,
        size: stream.size,
        restore_token: started.restore_token.filter(|token| !token.is_empty()),
    })
}

const BUS: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const SCREEN_CAST: &str = "org.freedesktop.portal.ScreenCast";
/// The first use waits for the person at the host to answer the dialog.
const DIALOG_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// The session bus portal. Untested on a real desktop session.
pub struct XdgPortal {
    bus: gio::DBusConnection,
    requests: u32,
}
impl XdgPortal {
    pub fn connect() -> Result<Self, DesktopError> {
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
            .map_err(unavailable)?;
        Ok(Self { bus, requests: 0 })
    }

    /// Calls a portal method that answers through a `Request` object and waits for its
    /// `Response` signal. `options` gets the handle token the request path is built from.
    fn request(
        &mut self,
        method: &str,
        before: Vec<glib::Variant>,
        options: glib::VariantDict,
        after: Vec<glib::Variant>,
    ) -> Result<glib::VariantDict, DesktopError> {
        use glib::prelude::*;
        self.requests += 1;
        let token = format!("mygs{}_{}", std::process::id(), self.requests);
        let sender = self
            .bus
            .unique_name()
            .ok_or_else(|| unavailable("no bus name"))?
            .trim_start_matches(':')
            .replace('.', "_");
        let path = format!("{PATH}/request/{sender}/{token}");
        options.insert_value("handle_token", &token.to_variant());
        let arguments =
            glib::Variant::tuple_from_iter(before.into_iter().chain([options.end()]).chain(after));
        // The signal is delivered on this private context, so nothing else has to run a loop.
        let context = glib::MainContext::new();
        let answer = std::rc::Rc::new(std::cell::RefCell::new(None));
        let waited = context
            .with_thread_default(|| -> Result<(), DesktopError> {
                let seen = answer.clone();
                let _subscription = self.bus.subscribe_to_signal(
                    Some(BUS),
                    Some("org.freedesktop.portal.Request"),
                    Some("Response"),
                    Some(&path),
                    None,
                    gio::DBusSignalFlags::NONE,
                    move |signal| *seen.borrow_mut() = Some(signal.parameters.clone()),
                );
                self.bus
                    .call_sync(
                        Some(BUS),
                        PATH,
                        SCREEN_CAST,
                        method,
                        Some(&arguments),
                        None,
                        gio::DBusCallFlags::NONE,
                        -1,
                        gio::Cancellable::NONE,
                    )
                    .map_err(unavailable)?;
                let deadline = std::time::Instant::now() + DIALOG_WAIT;
                while answer.borrow().is_none() {
                    if std::time::Instant::now() > deadline {
                        return Err(unavailable("the portal did not answer"));
                    }
                    if !context.iteration(false) {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                }
                Ok(())
            })
            .map_err(unavailable)?;
        waited?;
        let answer = answer.borrow_mut().take().expect("answer checked above");
        response(&answer)
    }
}

/// A `Response` signal body `(ua{sv})`: 0 is success, 1 the person cancelled.
fn response(answer: &glib::Variant) -> Result<glib::VariantDict, DesktopError> {
    if answer.type_().as_str() != "(ua{sv})" {
        return Err(unavailable("malformed portal response"));
    }
    match answer.child_value(0).get::<u32>() {
        Some(0) => Ok(glib::VariantDict::new(Some(&answer.child_value(1)))),
        Some(1) => Err(DesktopError::Denied),
        _ => Err(unavailable("the portal ended the request")),
    }
}

/// The `streams` value `a(ua{sv})` of a `Start` response.
fn streams(results: &glib::VariantDict) -> Vec<PortalStream> {
    let Some(list) = results
        .lookup_value("streams", None)
        .filter(|list| list.type_().as_str() == "a(ua{sv})")
    else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|stream| {
            let node_id = stream.child_value(0).get::<u32>()?;
            let size = glib::VariantDict::new(Some(&stream.child_value(1)))
                .lookup_value("size", None)
                .and_then(|size| size.get::<(i32, i32)>())
                .filter(|(width, height)| *width > 0 && *height > 0)
                .map(|(width, height)| (width as u32, height as u32));
            Some(PortalStream { node_id, size })
        })
        .collect()
}

fn session_path(session: &str) -> Result<glib::Variant, DesktopError> {
    use glib::prelude::*;
    glib::variant::ObjectPath::try_from(session.to_owned())
        .map(|path| path.to_variant())
        .map_err(|_| unavailable("malformed portal session"))
}

impl ScreenCastPortal for XdgPortal {
    fn create_session(&mut self) -> Result<String, DesktopError> {
        use glib::prelude::*;
        let options = glib::VariantDict::new(None);
        let token = format!("mygs{}", std::process::id());
        options.insert_value("session_handle_token", &token.to_variant());
        self.request("CreateSession", Vec::new(), options, Vec::new())?
            .lookup_value("session_handle", None)
            .and_then(|handle| handle.get::<String>())
            .ok_or_else(|| unavailable("the portal opened no session"))
    }

    fn select_sources(
        &mut self,
        session: &str,
        restore_token: Option<&str>,
    ) -> Result<(), DesktopError> {
        use glib::prelude::*;
        let options = glib::VariantDict::new(None);
        // 1 = monitors; 2 = cursor embedded in the frame; 2 = permission kept until revoked.
        options.insert_value("types", &1u32.to_variant());
        options.insert_value("multiple", &false.to_variant());
        options.insert_value("cursor_mode", &2u32.to_variant());
        options.insert_value("persist_mode", &2u32.to_variant());
        if let Some(token) = restore_token {
            options.insert_value("restore_token", &token.to_variant());
        }
        self.request(
            "SelectSources",
            vec![session_path(session)?],
            options,
            Vec::new(),
        )
        .map(|_| ())
    }

    fn start(&mut self, session: &str) -> Result<PortalStart, DesktopError> {
        use glib::prelude::*;
        let results = self.request(
            "Start",
            vec![session_path(session)?, "".to_variant()],
            glib::VariantDict::new(None),
            Vec::new(),
        )?;
        Ok(PortalStart {
            streams: streams(&results),
            restore_token: results
                .lookup_value("restore_token", None)
                .and_then(|token| token.get::<String>()),
        })
    }

    fn open_pipewire_remote(&mut self, session: &str) -> Result<OwnedFd, DesktopError> {
        use gio::prelude::*;
        let arguments = glib::Variant::tuple_from_iter([
            session_path(session)?,
            glib::VariantDict::new(None).end(),
        ]);
        let (reply, fds) = self
            .bus
            .call_with_unix_fd_list_sync(
                Some(BUS),
                PATH,
                SCREEN_CAST,
                "OpenPipeWireRemote",
                Some(&arguments),
                None,
                gio::DBusCallFlags::NONE,
                -1,
                None::<&gio::UnixFDList>,
                gio::Cancellable::NONE,
            )
            .map_err(unavailable)?;
        let index = (reply.type_().as_str() == "(h)")
            .then(|| reply.child_value(0).get::<glib::variant::Handle>())
            .flatten()
            .ok_or_else(|| unavailable("the portal sent no PipeWire connection"))?;
        fds.ok_or_else(|| unavailable("the portal sent no PipeWire connection"))?
            .get(index.0)
            .map_err(unavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glib::prelude::*;

    #[derive(Default)]
    struct FakePortal {
        calls: Vec<String>,
        answer: PortalStart,
        refuse: bool,
    }
    impl ScreenCastPortal for FakePortal {
        fn create_session(&mut self) -> Result<String, DesktopError> {
            self.calls.push("create".into());
            Ok("/session/1".into())
        }
        fn select_sources(
            &mut self,
            session: &str,
            restore_token: Option<&str>,
        ) -> Result<(), DesktopError> {
            self.calls
                .push(format!("select {session} {restore_token:?}"));
            Ok(())
        }
        fn start(&mut self, session: &str) -> Result<PortalStart, DesktopError> {
            self.calls.push(format!("start {session}"));
            if self.refuse {
                return Err(DesktopError::Denied);
            }
            Ok(self.answer.clone())
        }
        fn open_pipewire_remote(&mut self, session: &str) -> Result<OwnedFd, DesktopError> {
            self.calls.push(format!("open {session}"));
            Ok(std::fs::File::open("/dev/null").unwrap().into())
        }
    }

    fn screen(node_id: u32) -> PortalStream {
        PortalStream {
            node_id,
            size: Some((2560, 1440)),
        }
    }

    #[test]
    fn negotiation_runs_the_portal_calls_in_order_and_returns_the_next_token() {
        let mut portal = FakePortal {
            answer: PortalStart {
                streams: vec![screen(71), screen(72)],
                restore_token: Some("next".into()),
            },
            ..Default::default()
        };
        let stream = negotiate(&mut portal, Some("kept")).unwrap();
        assert_eq!(
            portal.calls,
            [
                "create",
                "select /session/1 Some(\"kept\")",
                "start /session/1",
                "open /session/1"
            ]
        );
        // The first shared screen, and the token for the next start, not the one just used.
        assert_eq!(stream.node_id, 71);
        assert_eq!(stream.size, Some((2560, 1440)));
        assert_eq!(stream.restore_token.as_deref(), Some("next"));
    }

    #[test]
    fn a_first_use_sends_no_token_and_an_empty_one_counts_as_none() {
        for token in [None, Some("")] {
            let mut portal = FakePortal {
                answer: PortalStart {
                    streams: vec![screen(5)],
                    restore_token: Some(String::new()),
                },
                ..Default::default()
            };
            let stream = negotiate(&mut portal, token).unwrap();
            assert_eq!(portal.calls[1], "select /session/1 None");
            assert_eq!(stream.restore_token, None);
        }
    }

    #[test]
    fn a_refused_dialog_and_an_empty_answer_have_their_own_codes() {
        let mut refused = FakePortal {
            refuse: true,
            ..Default::default()
        };
        let error = negotiate(&mut refused, None).unwrap_err();
        assert_eq!(error.code(), "desktop-capture-denied");
        // Nothing is opened after a refusal.
        assert!(!refused.calls.iter().any(|call| call.starts_with("open")));
        let mut empty = FakePortal::default();
        let error = negotiate(&mut empty, None).unwrap_err();
        assert_eq!(error.code(), "desktop-capture-unavailable");
        assert!(!empty.calls.iter().any(|call| call.starts_with("open")));
    }

    #[test]
    fn a_portal_response_is_read_by_its_code() {
        let results = glib::VariantDict::new(None);
        results.insert_value("restore_token", &"abc".to_variant());
        let body = |code: u32| glib::Variant::tuple_from_iter([code.to_variant(), results.end()]);
        let ok = response(&body(0)).unwrap();
        assert_eq!(
            ok.lookup_value("restore_token", None)
                .and_then(|token| token.get::<String>())
                .as_deref(),
            Some("abc")
        );
        assert_eq!(
            response(&body(1)).err().unwrap().code(),
            "desktop-capture-denied"
        );
        assert_eq!(
            response(&body(2)).err().unwrap().code(),
            "desktop-capture-unavailable"
        );
        assert!(response(&"x".to_variant()).is_err());
    }

    #[test]
    fn start_streams_are_parsed_and_malformed_ones_dropped() {
        let properties = glib::VariantDict::new(None);
        properties.insert_value("size", &(1920i32, 1080i32).to_variant());
        let good = glib::Variant::tuple_from_iter([42u32.to_variant(), properties.end()]);
        let bare = glib::Variant::tuple_from_iter([
            43u32.to_variant(),
            glib::VariantDict::new(None).end(),
        ]);
        let results = glib::VariantDict::new(None);
        results.insert_value(
            "streams",
            &glib::Variant::array_from_iter::<(u32, glib::VariantDict)>([good, bare]),
        );
        assert_eq!(
            streams(&results),
            [
                PortalStream {
                    node_id: 42,
                    size: Some((1920, 1080))
                },
                PortalStream {
                    node_id: 43,
                    size: None
                }
            ]
        );
        assert!(streams(&glib::VariantDict::new(None)).is_empty());
    }
}
