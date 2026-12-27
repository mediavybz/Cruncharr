//! What the page asks the browser for: storage, questions, files and pauses.

use std::future::Future;
use std::rc::Rc;

use dioxus::core::{current_scope_id, Runtime};
use dioxus::prelude::*;
use dioxus::web::WebEventExt;
use futures_channel::oneshot;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{
    Document, Element, Event, HtmlDocument, HtmlElement, HtmlInputElement, KeyboardEvent, Storage,
    Window,
};

pub fn window() -> Window {
    web_sys::window().expect("the page runs in a browser")
}

pub fn document() -> Document {
    window().document().expect("the window shows a page")
}

/// Runs work that goes on when the user opens another page.
pub fn run(work: impl Future<Output = ()> + 'static) {
    wasm_bindgen_futures::spawn_local(work);
}

pub async fn pause(milliseconds: u32) {
    gloo_timers::future::TimeoutFuture::new(milliseconds).await;
}

fn local() -> Option<Storage> {
    window().local_storage().ok().flatten()
}

fn session() -> Option<Storage> {
    window().session_storage().ok().flatten()
}

/// What this browser remembers for good.
pub fn remembered(key: &str) -> Option<String> {
    local()?.get_item(key).ok().flatten()
}

pub fn remember(key: &str, value: &str) -> bool {
    local().is_some_and(|storage| storage.set_item(key, value).is_ok())
}

/// What this tab remembers until it is closed.
pub fn kept(key: &str) -> Option<String> {
    session()?.get_item(key).ok().flatten()
}

pub fn keep(key: &str, value: Option<&str>) {
    let Some(storage) = session() else { return };
    // A full storage only means that the list is loaded again next time.
    let _ = match value {
        Some(value) => storage.set_item(key, value),
        None => storage.remove_item(key),
    };
}

pub fn confirm(question: &str) -> bool {
    window().confirm_with_message(question).unwrap_or(false)
}

pub fn prompt(question: &str) -> Option<String> {
    window().prompt_with_message(question).ok().flatten()
}

/// Whether text is marked. A click that ends marking must not open the card below it.
pub fn is_marking_text() -> bool {
    let selection = window().get_selection().ok().flatten();
    selection.is_some_and(|selection| !selection.is_collapsed())
}

pub fn is_hidden() -> bool {
    document().hidden()
}

pub fn is_narrow() -> bool {
    let query = window().match_media("(max-width: 768px)").ok().flatten();
    query.is_some_and(|query| query.matches())
}

pub fn element(id: &str) -> Option<Element> {
    document().get_element_by_id(id)
}

/// Calls back for as long as the part that listens is shown.
pub fn use_listener<E: JsCast + 'static>(name: &'static str, mut work: impl FnMut(E) + 'static) {
    let listener = use_hook(|| {
        let (runtime, scope) = (Runtime::current(), current_scope_id());
        let listener = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            runtime.in_scope(scope, || work(event.unchecked_into()));
        });
        let target = listener.as_ref().unchecked_ref();
        // Early, because scrolling is only reported where it happens.
        let _ = window().add_event_listener_with_callback_and_bool(name, target, true);
        Rc::new(listener)
    });
    use_drop(move || {
        let target = (*listener).as_ref().unchecked_ref();
        let _ = window().remove_event_listener_with_callback_and_bool(name, target, true);
    });
}

/// Calls back when the user clicks beside what the selector names, or presses Escape.
pub fn use_way_out(selector: impl AsRef<str> + 'static, mut leave: impl FnMut() + Copy + 'static) {
    use_listener("click", move |event: Event| {
        let target = event
            .target()
            .and_then(|target| target.dyn_into::<Element>().ok());
        let inside = target.and_then(|target| target.closest(selector.as_ref()).ok().flatten());
        if inside.is_none() {
            leave();
        }
    });
    use_listener("keydown", move |event: KeyboardEvent| {
        if event.key() == "Escape" {
            leave();
        }
    });
}

/// Work that goes on when the user opens another page, and whether it still does.
#[derive(Clone, Copy)]
pub struct Work {
    is_busy: Signal<bool>,
}

pub fn use_work() -> Work {
    Work {
        is_busy: use_signal(|| false),
    }
}

impl Work {
    pub fn is_busy(self) -> bool {
        *self.is_busy.read()
    }

    pub fn start(mut self, work: impl Future<Output = ()> + 'static) {
        self.is_busy.set(true);
        let (finished, ended) = oneshot::channel::<()>();
        run(async move {
            work.await;
            drop(finished);
        });
        // Ends with the part that shows the state.
        spawn(async move {
            let _ = ended.await;
            self.is_busy.set(false);
        });
    }
}

/// Sets what a box shows. The browser has ticked it already, even if that is not accepted.
pub fn check(event: &FormEvent, is_on: bool) {
    let target = event
        .data()
        .try_as_web_event()
        .and_then(|event| event.target());
    if let Some(input) = target.and_then(|target| target.dyn_into::<HtmlInputElement>().ok()) {
        input.set_checked(is_on);
    }
}

pub fn scroll_to(element: &Element) {
    let options = web_sys::ScrollIntoViewOptions::new();
    options.set_block(web_sys::ScrollLogicalPosition::Center);
    element.scroll_into_view_with_scroll_into_view_options(&options);
}

/// Copies text. The newer way that browsers have for this does not work without HTTPS.
pub fn copy(text: &str) -> bool {
    let copied = || -> Result<bool, JsValue> {
        let page: HtmlDocument = document().unchecked_into();
        let body = page.body().ok_or(JsValue::NULL)?;
        let before = page.active_element();
        let field: HtmlInputElement = page.create_element("input")?.unchecked_into();
        field.set_class_name("visually-hidden");
        field.set_value(text);
        body.append_child(&field)?;
        field.select();
        let is_copied = page.exec_command("copy");
        field.remove();
        if let Some(before) = before.and_then(|before| before.dyn_into::<HtmlElement>().ok()) {
            before.focus()?;
        }
        is_copied
    };
    copied().unwrap_or(false)
}

/// Saves data as a file on this device.
pub fn save_file(blob: &web_sys::Blob, name: &str) -> Result<(), JsValue> {
    let address = web_sys::Url::create_object_url_with_blob(blob)?;
    let link: web_sys::HtmlAnchorElement = document().create_element("a")?.unchecked_into();
    link.set_href(&address);
    link.set_download(name);
    link.click();
    web_sys::Url::revoke_object_url(&address)
}

/// Brings a tab into view on phones, where the row of tabs is wider than the screen.
pub fn scroll_into_row(tab: &Element) {
    if is_narrow() {
        let options = web_sys::ScrollIntoViewOptions::new();
        options.set_behavior(web_sys::ScrollBehavior::Smooth);
        options.set_block(web_sys::ScrollLogicalPosition::Nearest);
        options.set_inline(web_sys::ScrollLogicalPosition::Center);
        tab.scroll_into_view_with_scroll_into_view_options(&options);
    }
}
