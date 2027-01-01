//! Bouton d'icône pour rafraîchir une liste.

use dioxus::prelude::*;

use crate::client::components::icons::IconReload;

#[component]
pub fn RefreshButton(onclick: EventHandler<()>) -> Element {
    rsx! {
        button {
            class: "refresh-button",
            r#type: "button",
            aria_label: "Rafraîchir",
            onclick: move |_| onclick.call(()),
            IconReload {}
        }
    }
}
