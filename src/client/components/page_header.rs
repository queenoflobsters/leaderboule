//! En-tête de page partagé avec titre, sous-titre, icône et actions.

use dioxus::prelude::*;

#[component]
pub fn PageHeader(
    title: String,
    #[props(default)] subtitle: Option<String>,
    #[props(default)] icon: Option<Element>,
    #[props(default)] actions: Option<Element>,
) -> Element {
    rsx! {
        header { class: "page-header",
            div { class: "page-header-main",
                h1 { class: "page-header-title",
                    if let Some(icon) = icon {
                        span { class: "page-header-icon", {icon} }
                    }
                    "{title}"
                }
                if let Some(subtitle) = subtitle {
                    p { class: "page-header-subtitle", "{subtitle}" }
                }
            }
            if let Some(actions) = actions {
                div { class: "page-header-actions", {actions} }
            }
        }
    }
}
