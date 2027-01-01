//! Champ de recherche partagé avec bouton d'effacement.

use std::rc::Rc;

use dioxus::prelude::*;

use crate::client::components::icons::IconClose;

#[component]
pub fn SearchInput(
    value: Signal<String>,
    placeholder: String,
    aria_label: String,
    on_input: EventHandler<String>,
    on_clear: EventHandler<()>,
    #[props(default)] class: String,
) -> Element {
    let mut input_element = use_signal(|| None::<Rc<MountedData>>);
    let current_value = value();
    let clear = move |_| {
        on_clear.call(());
        if let Some(input) = input_element.peek().clone() {
            spawn(async move {
                let _ = input.set_focus(true).await;
            });
        }
    };

    rsx! {
        div { class: "search-input-group {class}",
            input {
                class: "search-input",
                r#type: "search",
                placeholder,
                aria_label,
                value: "{current_value}",
                onmounted: move |event: MountedEvent| input_element.set(Some(event.data())),
                oninput: move |evt| on_input.call(evt.value()),
            }
            if !current_value.is_empty() {
                button {
                    class: "search-input-clear",
                    r#type: "button",
                    aria_label: "Effacer la recherche",
                    onclick: clear,
                    IconClose {}
                }
            }
        }
    }
}
