use crate::{Command, Failure};
use anyhow::{Context, Result};
use gtk::prelude::*;
use mygs_bridge::web_sign_in::{Page, Session, Url, WindowSet, window_user_agent};
use std::{cell::RefCell, collections::HashMap, path::PathBuf, rc::Rc, sync::Arc};
use tao::{
    dpi::LogicalSize,
    event_loop::{EventLoopProxy, EventLoopWindowTarget},
    platform::unix::WindowExtUnix,
    window::{Window, WindowBuilder, WindowId},
};
use webkit2gtk::WebViewExt as WebKitViewExt;
use wry::{
    NewWindowFeatures, NewWindowResponse, PageLoadEvent, WebContext, WebView, WebViewBuilder,
    WebViewBuilderExtUnix, WebViewExtUnix,
};

struct Native {
    web: WebView,
    window: Window,
}

pub struct Browser {
    target: EventLoopWindowTarget<Command>,
    events: EventLoopProxy<Command>,
    session: Arc<Session>,
    page: Arc<Page>,
    primary: WindowId,
    admission: RefCell<WindowSet<WindowId>>,
    #[cfg(test)]
    finish_decision: std::cell::Cell<Option<bool>>,
    windows: RefCell<HashMap<WindowId, Native>>,
    context: RefCell<WebContext>,
}

impl Browser {
    pub fn open(
        target: EventLoopWindowTarget<Command>,
        events: EventLoopProxy<Command>,
        session: Arc<Session>,
        page: Arc<Page>,
        profile: PathBuf,
        title: String,
    ) -> Result<Rc<Self>> {
        let window = WindowBuilder::new()
            .with_title(title)
            .with_inner_size(LogicalSize::new(1000., 760.))
            .with_min_inner_size(LogicalSize::new(480., 540.))
            .build(&target)
            .context(Failure::Window)?;
        window
            .gtk_window()
            .set_position(gtk::WindowPosition::Center);
        let browser = Rc::new(Self {
            target,
            events,
            session,
            page,
            primary: window.id(),
            admission: RefCell::default(),
            #[cfg(test)]
            finish_decision: Default::default(),
            windows: RefCell::default(),
            context: RefCell::new(WebContext::new(Some(profile))),
        });
        browser.admission.borrow_mut().reserve(window.id());
        browser.attach(window, None)?;
        Ok(browser)
    }

    fn attach(
        self: &Rc<Self>,
        window: Window,
        opener: Option<webkit2gtk::WebView>,
    ) -> Result<webkit2gtk::WebView> {
        let id = window.id();
        let provider = opener.is_some();
        let container = window.default_vbox().context(Failure::Window)?;
        let mut context = self.context.borrow_mut();
        // The windows own the callbacks. Weak references let CloseAll drop the
        // entire group, including the hidden main window, before the exchange.
        let navigation = Rc::downgrade(self);
        let load = Rc::downgrade(self);
        let popup = Rc::downgrade(self);
        let builder = WebViewBuilder::new_with_web_context(&mut context)
            .with_user_agent(window_user_agent(provider))
            .with_navigation_handler(move |address| {
                let (Some(browser), Ok(url)) = (navigation.upgrade(), Url::parse(&address)) else {
                    return false;
                };
                let allow = browser.session.navigate(&browser.page, &url);
                #[cfg(test)]
                if url.as_str().starts_with(browser.page.finish.as_str()) {
                    browser.finish_decision.set(Some(allow));
                }
                allow
            })
            .with_on_page_load_handler(move |event, address| {
                let (Some(browser), Ok(url)) = (load.upgrade(), Url::parse(&address)) else {
                    return;
                };
                if let Some(script) = browser.session.page_load(
                    &browser.page,
                    &url,
                    matches!(event, PageLoadEvent::Finished),
                    provider,
                ) && let Some(native) = browser.windows.borrow().get(&id)
                {
                    let _ = native.web.evaluate_script(&script);
                }
            })
            .with_new_window_req_handler(move |address, features| {
                let (Some(browser), Ok(url)) = (popup.upgrade(), Url::parse(&address)) else {
                    return NewWindowResponse::Deny;
                };
                browser.popup(&url, features)
            })
            .with_download_started_handler(|_, _| false);
        let builder = match opener {
            Some(view) => builder.with_related_view(view),
            // As Tauri did: the page loads as the view is built, with WebKit's own languages.
            None => builder
                .with_initialization_script(self.session.initialization_script())
                .with_url(self.page.url.as_str()),
        };
        let web = builder.build_gtk(container).context(Failure::WebKit)?;
        let widget = web.webview();
        let weak = Rc::downgrade(self);
        widget.connect_web_process_terminated(move |_, _| {
            if let Some(browser) = weak.upgrade() {
                browser.session.web_process_terminated();
            }
        });
        if provider {
            // WebKit destroys its widget on window.close(). Drop Tao's native
            // container on the next event, outside the GTK signal.
            let events = self.events.clone();
            widget.connect_destroy(move |_| {
                let _ = events.send_event(Command::Close(id));
            });
        }
        window.set_focus();
        self.windows.borrow_mut().insert(id, Native { web, window });
        Ok(widget)
    }

    fn popup(self: &Rc<Self>, url: &Url, features: NewWindowFeatures) -> NewWindowResponse {
        if !self.session.popup(&self.page, url) || !self.admission.borrow().available() {
            return NewWindowResponse::Deny;
        }
        let mut builder = WindowBuilder::new()
            .with_title("Account sign-in")
            .with_inner_size(features.size.unwrap_or(LogicalSize::new(760., 760.)))
            .with_min_inner_size(LogicalSize::new(420., 480.));
        if let Some(position) = features.position {
            builder = builder.with_position(position);
        }
        let Ok(window) = builder.build(&self.target) else {
            return NewWindowResponse::Deny;
        };
        let id = window.id();
        if !self.admission.borrow_mut().reserve(id) {
            return NewWindowResponse::Deny;
        }
        let Ok(webview) = self.attach(window, Some(features.opener.webview)) else {
            self.admission.borrow_mut().labels.remove(&id);
            return NewWindowResponse::Deny;
        };
        self.windows.borrow()[&self.primary]
            .window
            .set_visible(false);
        NewWindowResponse::Create { webview }
    }

    pub fn close(&self, id: WindowId) {
        if id == self.primary {
            self.admission.borrow_mut().closing = true;
            self.session.cancel();
        } else if self.windows.borrow_mut().remove(&id).is_some() {
            self.admission.borrow_mut().labels.remove(&id);
            let windows = self.windows.borrow();
            let parent = &windows[&self.primary].window;
            parent.set_visible(true);
            parent.set_focus();
        }
    }
}

#[cfg(test)]
#[path = "desktop_test.rs"]
mod desktop_test;
