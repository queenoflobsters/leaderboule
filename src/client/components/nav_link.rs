//! Lien de navigation de la barre latérale.

use dioxus::prelude::*;

use crate::client::route::Route;

#[component]
pub fn NavLink(
    to: Route,
    icon: Element,
    label: String,
    onclick: EventHandler<MouseEvent>,
    #[props(default = "link-entry".to_string())] class: String,
) -> Element {
    rsx! {
        Link {
            class,
            to,
            active_class: "active-route",
            onclick: move |evt| onclick.call(evt),
            {icon}
            "{label}"
        }
    }
}
