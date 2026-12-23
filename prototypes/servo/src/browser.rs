//! One Servo page, driven the way the server's tools would.

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

use serde::Deserialize;
use servo::{
    CreateNewWebViewRequest, DevicePoint, EmbedderControl, EventLoopWaker, InputEvent, JSValue,
    Key, KeyState, KeyboardEvent, LoadStatus, MouseButton, MouseButtonAction, MouseButtonEvent,
    MouseMoveEvent, NamedKey, Opts, Preferences, RenderingContext, RgbaImage, Servo, ServoBuilder,
    SimpleDialog, SoftwareRenderingContext, WebResourceLoad, WebResourceResponse, WebView,
    WebViewBuilder, WebViewDelegate,
};
use url::Url;

const ELEMENTS: &str = include_str!("elements.js");

pub struct Options {
    /// The way out. Servo has no other.
    pub proxy: String,
    pub certificates: Option<String>,
    /// Where cookies are kept. None keeps nothing.
    pub data_dir: Option<PathBuf>,
    /// A host refused by Servo's own hook, to see what the hook sees.
    pub refuse_in_hook: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Page {
    pub title: String,
    pub url: String,
    pub text: usize,
    pub elements: Vec<Element>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Element {
    #[serde(rename = "ref")]
    pub reference: String,
    pub role: String,
    pub name: String,
    pub value: String,
}

/// What Servo tells the program that holds it.
struct Seen {
    context: Rc<dyn RenderingContext>,
    refuse: Option<String>,
    views: RefCell<Vec<WebView>>,
    dialog: RefCell<Option<SimpleDialog>>,
    console: RefCell<Vec<String>>,
    /// Each request as the hook was shown it, and whether it was a redirect.
    requests: RefCell<Vec<(String, bool)>>,
    crashed: Cell<bool>,
}

struct Delegate(Rc<Seen>);

impl WebViewDelegate for Delegate {
    fn notify_new_frame_ready(&self, view: WebView) {
        view.paint();
    }

    fn notify_crashed(&self, _: WebView, reason: String, _: Option<String>) {
        self.0
            .console
            .borrow_mut()
            .push(format!("[crash] {reason}"));
        self.0.crashed.set(true);
    }

    fn show_console_message(&self, _: WebView, level: servo::ConsoleLogLevel, text: String) {
        self.0
            .console
            .borrow_mut()
            .push(format!("[{level:?}] {text}"));
    }

    fn show_embedder_control(&self, _: WebView, control: EmbedderControl) {
        // Dropping one answers it with a no.
        if let EmbedderControl::SimpleDialog(dialog) = control {
            *self.0.dialog.borrow_mut() = Some(dialog);
        }
    }

    fn request_create_new(&self, _: WebView, request: CreateNewWebViewRequest) {
        let view = request
            .builder(self.0.context.clone())
            .delegate(Rc::new(Delegate(self.0.clone())))
            .build();
        self.0.views.borrow_mut().push(view);
    }

    fn load_web_resource(&self, _: WebView, load: WebResourceLoad) {
        let request = load.request();
        let url = request.url.clone();
        self.0
            .requests
            .borrow_mut()
            .push((url.to_string(), request.is_redirect));
        let host = url.as_url().host_str().unwrap_or_default();
        let place = format!(
            "{host}:{}",
            url.as_url().port_or_known_default().unwrap_or(0)
        );
        if self.0.refuse.as_deref() == Some(place.as_str()) {
            load.intercept(WebResourceResponse::new(url.into_url()))
                .cancel();
        }
    }
}

#[derive(Clone)]
struct Waker(mpsc::Sender<()>);

impl EventLoopWaker for Waker {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(self.clone())
    }

    fn wake(&self) {
        let _ = self.0.send(());
    }
}

pub struct Browser {
    seen: Rc<Seen>,
    woken: mpsc::Receiver<()>,
    servo: Servo,
}

impl Browser {
    pub fn new(options: Options) -> Self {
        let context: Rc<dyn RenderingContext> = Rc::new(
            SoftwareRenderingContext::new(dpi::PhysicalSize::new(1280, 900))
                .expect("a software renderer"),
        );
        context.make_current().expect("the renderer can be used");
        let mut preferences = Preferences::default();
        preferences.network_http_proxy_uri = options.proxy.clone();
        preferences.network_https_proxy_uri = options.proxy;
        preferences.network_http_no_proxy = String::new();
        let (sender, woken) = mpsc::channel();
        let servo = ServoBuilder::default()
            .opts(Opts {
                certificate_path: options.certificates,
                temporary_storage: options.data_dir.is_none(),
                config_dir: options.data_dir,
                ..Opts::default()
            })
            .preferences(preferences)
            .event_loop_waker(Box::new(Waker(sender)))
            .build();
        servo.setup_logging();
        Self {
            seen: Rc::new(Seen {
                context,
                refuse: options.refuse_in_hook,
                views: RefCell::default(),
                dialog: RefCell::default(),
                console: RefCell::default(),
                requests: RefCell::default(),
                crashed: Cell::new(false),
            }),
            woken,
            servo,
        }
    }

    /// Run Servo until `done`, or until `most` has passed.
    pub fn until(&self, most: Duration, done: impl Fn() -> bool) -> bool {
        let end = Instant::now() + most;
        loop {
            self.servo.spin_event_loop();
            if done() {
                return true;
            }
            if Instant::now() > end {
                return false;
            }
            let _ = self.woken.recv_timeout(Duration::from_millis(10));
        }
    }

    /// The page in front: the last one opened.
    fn view(&self) -> WebView {
        self.seen
            .views
            .borrow()
            .last()
            .expect("a page is open")
            .clone()
    }

    pub fn tabs(&self) -> usize {
        self.seen.views.borrow().len()
    }

    /// Open `url`. False if it had not finished loading in time.
    pub fn open(&self, url: &str, most: Duration) -> bool {
        self.seen.views.borrow_mut().clear();
        self.seen.requests.borrow_mut().clear();
        self.seen.console.borrow_mut().clear();
        self.seen.dialog.borrow_mut().take();
        let view = WebViewBuilder::new(&self.servo, self.seen.context.clone())
            .url(Url::parse(url).expect("a URL"))
            .delegate(Rc::new(Delegate(self.seen.clone())))
            .build();
        view.show();
        view.set_focused(true);
        self.seen.views.borrow_mut().push(view);
        self.settle(most)
    }

    /// Wait for the page in front to load, or for a dialog to hold it up.
    pub fn settle(&self, most: Duration) -> bool {
        // A click starts its navigation a moment later.
        self.until(Duration::from_millis(300), || self.has_dialog());
        self.until(most, || {
            self.has_dialog()
                || self.seen.crashed.get()
                || self.view().load_status() == LoadStatus::Complete
        })
    }

    pub fn js(&self, script: &str) -> Result<JSValue, String> {
        let slot = Rc::new(RefCell::new(None));
        let into = slot.clone();
        self.view()
            .evaluate_javascript(script, move |result| *into.borrow_mut() = Some(result));
        self.until(Duration::from_secs(10), || slot.borrow().is_some());
        match slot.take() {
            Some(result) => result.map_err(|e| format!("{e:?}")),
            None => Err("no answer".into()),
        }
    }

    pub fn page(&self) -> Result<Page, String> {
        match self.js(ELEMENTS)? {
            JSValue::String(json) => serde_json::from_str(&json).map_err(|e| e.to_string()),
            other => Err(format!("{other:?}")),
        }
    }

    pub fn find(&self, role: &str, name: &str) -> Element {
        let page = self.page().expect("the page can be read");
        page.elements
            .iter()
            .find(|e| e.role == role && e.name == name)
            .unwrap_or_else(|| panic!("no {role} {name:?} in {page:?}"))
            .clone()
    }

    /// Click with the mouse, at the middle of the element, if that is what
    /// is there.
    pub fn click(&self, element: &Element) -> Result<(), String> {
        let index: usize = element.reference[1..].parse().expect("a ref");
        let script = format!(
            "(() => {{ const e = window.__refs[{index} - 1]; e.scrollIntoView({{block: 'center'}});
              const b = e.getBoundingClientRect(), x = b.x + b.width / 2, y = b.y + b.height / 2;
              const hit = document.elementFromPoint(x, y);
              return e === hit || e.contains(hit) ? [x, y] : 'covered by ' + (hit && hit.outerHTML.slice(0, 80)); }})()"
        );
        let JSValue::Array(point) = self.js(&script)? else {
            return Err(format!("{:?}", self.js(&script)?));
        };
        let [JSValue::Number(x), JSValue::Number(y)] = point[..] else {
            return Err(format!("{point:?}"));
        };
        // Let the scroll reach the renderer, which finds what is clicked.
        self.screenshot()?;
        let view = self.view();
        let point = DevicePoint::new(x as f32, y as f32).into();
        view.notify_input_event(InputEvent::MouseMove(MouseMoveEvent::new(point)));
        for action in [MouseButtonAction::Down, MouseButtonAction::Up] {
            view.notify_input_event(InputEvent::MouseButton(MouseButtonEvent::new(
                action,
                MouseButton::Primary,
                point,
            )));
        }
        Ok(())
    }

    pub fn press(&self, key: Key) {
        for state in [KeyState::Down, KeyState::Up] {
            self.view().notify_input_event(InputEvent::Keyboard(
                KeyboardEvent::from_state_and_key(state, key.clone()),
            ));
        }
    }

    /// Replace what a field holds, with key presses.
    pub fn fill(&self, element: &Element, text: &str) -> Result<(), String> {
        self.click(element)?;
        self.js("document.activeElement.select?.()")?;
        self.press(Key::Named(NamedKey::Backspace));
        for c in text.chars() {
            self.press(Key::Character(c.to_string()));
        }
        self.until(Duration::from_millis(300), || false);
        Ok(())
    }

    pub fn screenshot(&self) -> Result<RgbaImage, String> {
        let slot = Rc::new(RefCell::new(None));
        let into = slot.clone();
        self.view()
            .take_screenshot(None, move |result| *into.borrow_mut() = Some(result));
        self.until(Duration::from_secs(10), || slot.borrow().is_some());
        match slot.take() {
            Some(result) => result.map_err(|e| format!("{e:?}")),
            None => Err("no picture in ten seconds".into()),
        }
    }

    pub fn has_dialog(&self) -> bool {
        self.seen.dialog.borrow().is_some()
    }

    /// Answer the dialog, and give what it said.
    pub fn answer(&self, yes: bool) -> Option<String> {
        let dialog = self.seen.dialog.borrow_mut().take()?;
        let message = dialog.message().to_string();
        match yes {
            true => dialog.confirm(),
            false => dialog.dismiss(),
        }
        Some(message)
    }

    pub fn console(&self) -> Vec<String> {
        self.seen.console.borrow().clone()
    }

    pub fn requests(&self) -> Vec<(String, bool)> {
        self.seen.requests.borrow().clone()
    }

    pub fn crashed(&self) -> bool {
        self.seen.crashed.get()
    }
}

impl Drop for Browser {
    /// A page holds its delegate and the delegate holds the pages, so without
    /// this neither goes. Servo then never shuts down, which is when it
    /// writes its cookies.
    fn drop(&mut self) {
        self.seen.dialog.borrow_mut().take();
        self.seen.views.borrow_mut().clear();
    }
}
