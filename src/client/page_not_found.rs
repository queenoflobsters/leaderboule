use dioxus::prelude::*;

#[component]
pub fn PageNotFound(segments: Vec<String>, #[props(default = true)] animated: bool) -> Element {
    let _ = segments;
    rsx! {
        div { class: "not-found route-container",
            p {
                class: if animated { "not-found-code animated" } else { "not-found-code" },
                "404"
            }
            h1 { "Page non trouvée" }
            p { class: "not-found-message", "Désolé, cette page n'existe pas." }
        }
    }
}
