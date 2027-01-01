//! Bouton de filtre avec état actif.

use dioxus::prelude::*;

#[component]
pub fn FilterButton(label: String, active: bool, onclick: EventHandler<()>) -> Element {
    rsx! {
        button {
            class: if active { "filter-button active" } else { "filter-button" },
            r#type: "button",
            aria_pressed: active,
            onclick: move |_| onclick.call(()),
            "{label}"
        }
    }
}
