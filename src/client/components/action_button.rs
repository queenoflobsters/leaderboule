//! Bouton d'action générique (éléments de menu, actions simples).

use dioxus::prelude::*;

#[component]
pub fn ActionButton(
    label: String,
    onclick: EventHandler<()>,
    #[props(default)] class: String,
    #[props(default)] disabled: bool,
) -> Element {
    rsx! {
        button {
            class,
            r#type: "button",
            disabled,
            onclick: move |_| onclick.call(()),
            "{label}"
        }
    }
}
