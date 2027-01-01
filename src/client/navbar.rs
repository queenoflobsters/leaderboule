use std::{cell::Cell, rc::Rc};

#[cfg(all(target_arch = "wasm32", feature = "web"))]
use std::cell::RefCell;

use crate::client::{
    access::use_access_context,
    components::{
        feedback::{Feedback, FeedbackMessage},
        icons::{IconAccount, IconBook, IconHamburger, IconLeaderboard, IconPen, IconShield},
    },
    route::Route,
};
use dioxus::prelude::*;

#[cfg(all(target_arch = "wasm32", feature = "web"))]
mod browser {
    use dioxus::prelude::{KeyboardEvent, Modifiers, ModifiersInteraction, Signal, WritableExt};
    use wasm_bindgen::{prelude::Closure, JsCast};
    use web_sys::{Document, Element, HtmlElement, MediaQueryList, Window};

    const DESKTOP_MEDIA_QUERY: &str = "(min-width: 48rem)";
    const FOCUSABLE_SELECTOR: &str = "a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex=\"-1\"])";

    pub struct ViewportListener {
        mq: MediaQueryList,
        closure: Closure<dyn FnMut()>,
    }

    impl Drop for ViewportListener {
        fn drop(&mut self) {
            let _ = self.mq.remove_event_listener_with_callback(
                "change",
                self.closure.as_ref().unchecked_ref(),
            );
        }
    }

    pub fn install_viewport_listener(mut is_mobile: Signal<bool>) -> Option<ViewportListener> {
        let mq = window()?.match_media(DESKTOP_MEDIA_QUERY).ok().flatten()?;
        let mq_for_callback: MediaQueryList = mq.clone();
        let closure = Closure::<dyn FnMut()>::new(move || {
            is_mobile.set(!mq_for_callback.matches());
        });
        mq.add_event_listener_with_callback("change", closure.as_ref().unchecked_ref())
            .ok()?;
        Some(ViewportListener { mq, closure })
    }

    pub fn is_mobile_layout() -> bool {
        window()
            .and_then(|win| win.match_media(DESKTOP_MEDIA_QUERY).ok().flatten())
            .is_some_and(|mq| !mq.matches())
    }

    pub fn focus_sidebar() {
        let Some(document) = document() else {
            return;
        };
        let Some(sidebar) = document.get_element_by_id("app-sidebar") else {
            return;
        };
        let target = focusable_in(&sidebar).into_iter().next().unwrap_or(sidebar);
        focus_element(&target);
    }

    pub fn focus_toggle() {
        if let Some(toggle) = document().and_then(|doc| doc.get_element_by_id("navbar-menu-toggle"))
        {
            focus_element(&toggle);
        }
    }

    pub fn trap_focus(event: &KeyboardEvent) {
        if !is_mobile_layout() {
            return;
        }
        let Some(document) = document() else {
            return;
        };
        let Some(sidebar) = document.get_element_by_id("app-sidebar") else {
            return;
        };
        let items = focusable_in(&sidebar);
        let Some(first) = items.first() else {
            return;
        };
        let Some(last) = items.last() else {
            return;
        };
        let active = document.active_element();
        let active_in_items = active
            .as_ref()
            .is_some_and(|active| items.iter().any(|item| item == active));
        let shift = event.modifiers().contains(Modifiers::SHIFT);

        if shift {
            if active.as_ref() == Some(first) || !active_in_items {
                event.prevent_default();
                focus_element(last);
            }
        } else if active.as_ref() == Some(last) || !active_in_items {
            event.prevent_default();
            focus_element(first);
        }
    }

    fn focusable_in(container: &Element) -> Vec<Element> {
        let Ok(nodes) = container.query_selector_all(FOCUSABLE_SELECTOR) else {
            return Vec::new();
        };
        let mut focusable = Vec::new();
        for index in 0..nodes.length() {
            let Some(node) = nodes.get(index) else {
                continue;
            };
            let Ok(element) = node.dyn_into::<Element>() else {
                continue;
            };
            if is_visible(&element) {
                focusable.push(element);
            }
        }
        focusable
    }

    fn is_visible(element: &Element) -> bool {
        element
            .dyn_ref::<HtmlElement>()
            .is_some_and(|html| html.offset_parent().is_some())
    }

    fn focus_element(element: &Element) {
        if let Some(html) = element.dyn_ref::<HtmlElement>() {
            let _ = html.focus();
        }
    }

    fn window() -> Option<Window> {
        web_sys::window()
    }

    fn document() -> Option<Document> {
        window().and_then(|win| win.document())
    }
}

#[component]
pub fn Navbar() -> Element {
    let access_context = use_access_context()?;
    let access_state = access_context.current();
    let (username, is_admin) = match &access_state {
        Some(Ok(access)) => (access.username.clone(), access.is_admin),
        _ => ("Mon compte".to_string(), false),
    };
    let mut is_open = use_signal(|| false);
    let is_mobile = use_signal(|| {
        #[cfg(all(target_arch = "wasm32", feature = "web"))]
        {
            browser::is_mobile_layout()
        }
        #[cfg(not(all(target_arch = "wasm32", feature = "web")))]
        {
            false
        }
    });
    #[cfg(all(target_arch = "wasm32", feature = "web"))]
    let viewport_listener =
        use_hook(|| Rc::new(RefCell::new(browser::install_viewport_listener(is_mobile))));
    #[cfg(not(all(target_arch = "wasm32", feature = "web")))]
    let viewport_listener = use_hook(|| ());
    let was_open = use_hook(|| Rc::new(Cell::new(false)));
    let current_route = use_route::<Route>();
    let on_link_click = move |_| {
        #[cfg(target_arch = "wasm32")] // make rust-analyzer ignore the block
        #[cfg(feature = "web")]
        if let Some(window) = web_sys::window() {
            if let Ok(Some(mq)) = window.match_media("(max-width: 48rem)") {
                if mq.matches() {
                    is_open.set(false);
                }
            }
        }
    };

    use_effect(move || {
        let open = is_open();
        let was_open = was_open.replace(open);
        #[cfg(all(target_arch = "wasm32", feature = "web"))]
        {
            if open {
                browser::focus_sidebar();
            } else if was_open {
                browser::focus_toggle();
            }
        }
        #[cfg(not(all(target_arch = "wasm32", feature = "web")))]
        {
            let _ = (open, was_open);
        }
    });

    use_drop(move || {
        #[cfg(all(target_arch = "wasm32", feature = "web"))]
        viewport_listener.borrow_mut().take();
        #[cfg(not(all(target_arch = "wasm32", feature = "web")))]
        let _ = &viewport_listener;
    });

    let on_keydown = move |event: KeyboardEvent| {
        if !is_open() {
            return;
        }
        if event.key() == Key::Escape {
            event.prevent_default();
            is_open.set(false);
            return;
        }
        if event.key() != Key::Tab {
            return;
        }
        #[cfg(all(target_arch = "wasm32", feature = "web"))]
        browser::trap_focus(&event);
        #[cfg(not(all(target_arch = "wasm32", feature = "web")))]
        let _ = &event;
    };

    let drawer_open = is_open();
    let mobile_layout = is_mobile();
    let hide_background = drawer_open && mobile_layout;

    rsx! {
        div {
            onkeydown: on_keydown,

            // Top bar fixed at top
            header {
                class: "top-bar",
                inert: if hide_background { Some(true) } else { None },
                aria_hidden: if hide_background { Some("true") } else { None },
                button {
                    id: "navbar-menu-toggle",
                    class: if drawer_open {"hamburger open"} else {"hamburger"},
                    r#type: "button",
                    aria_label: if drawer_open { "Fermer le menu" } else { "Ouvrir le menu" },
                    aria_expanded: drawer_open,
                    aria_controls: "app-sidebar",
                    onclick: move |_| is_open.toggle(),
                    IconHamburger {}
                }
                div { {current_route.title()} }
            }

            // Sliding Sidebar
            if drawer_open {
                div {
                    id: "navbar-backdrop",
                    class: "sidebar-backdrop",
                    role: "presentation",
                    aria_hidden: "true",
                    onclick: move |_| is_open.set(false),
                }
                nav {
                    id: "app-sidebar",
                    class: "sidebar",
                    tabindex: "-1",
                    aria_label: "Navigation principale",
                    if mobile_layout {
                        button {
                            class: "link-entry sidebar-close",
                            r#type: "button",
                            onclick: move |_| is_open.set(false),
                            IconHamburger {}
                            "Fermer le menu"
                        }
                    }
                    div { class: "links-container normal-routes",
                        Link {
                            class: "link-entry",
                            to: Route::Leaderboard {},
                            active_class: "active-route",
                            onclick: on_link_click,
                            IconLeaderboard {}
                            {Route::Leaderboard.title()}
                        }
                        Link {
                            class: "link-entry",
                            to: Route::NewGame {},
                            active_class: "active-route",
                            onclick: on_link_click,
                            IconPen {}
                            {Route::NewGame.title()}
                        }
                        Link {
                            class: "link-entry",
                            to: Route::History {},
                            active_class: "active-route",
                            onclick: on_link_click,
                            IconBook {}
                            {Route::History.title()}
                        }
                        { if is_admin { rsx! {
                            Link {
                                class: "link-entry admin-link",
                                to: Route::Moderation {},
                                active_class: "active-route",
                                onclick: on_link_click,
                                IconShield {}
                                {Route::Moderation.title()}
                            }
                        }} else { rsx! {} } }
                    }
                    div { class: "links-container account-route",
                        Link {
                            class: "link-entry",
                            to: Route::Account {},
                            active_class: "active-route",
                            onclick: on_link_click,
                            IconAccount {}
                            "{username}"
                        }
                        match access_state {
                            Some(Ok(_)) => rsx! {},
                            Some(Err(error)) => rsx! {
                                Feedback {
                                    class: "sidebar-feedback".to_string(),
                                    message: Some(error.into()),
                                }
                            },
                            None => rsx! {
                                Feedback {
                                    class: "sidebar-feedback".to_string(),
                                    message: Some(FeedbackMessage::loading("Chargement...")),
                                }
                            },
                        }
                    }
                }
            }

            // Page content injected here
            main {
                class: if drawer_open { "main-content open" } else { "main-content" },
                inert: if hide_background { Some(true) } else { None },
                aria_hidden: if hide_background { Some("true") } else { None },
                Outlet::<Route> {}
            }
        }
    }
}
