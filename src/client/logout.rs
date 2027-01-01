use dioxus::prelude::*;

use crate::{
    api::auth,
    client::{
        components::feedback::{Feedback, FeedbackMessage},
        route::Route,
    },
};

#[component]
pub fn Logout() -> Element {
    let nav = navigator();
    let mut loading = use_signal(|| false);
    let mut error = use_signal(|| Option::<String>::None);

    let logout = move |_| {
        if loading() {
            return;
        }
        loading.set(true);
        error.set(None);
        spawn(async move {
            match auth::logout().await {
                Ok(()) => {
                    nav.replace(Route::Login {});
                }
                Err(err) => {
                    error.set(Some(err.to_string()));
                    loading.set(false);
                }
            }
        });
    };

    rsx! {
        div { class: "abnormal-state-message",
            p { "Voulez-vous vraiment vous déconnecter ?" }
            if let Some(err) = error() {
                Feedback { message: Some(FeedbackMessage::error(err)) }
            }
            button {
                class: "important-button",
                r#type: "button",
                disabled: loading(),
                onclick: logout,
                {if loading() { "Déconnexion..." } else { "Se déconnecter" }}
            }
            Link { class: "important-button", to: Route::Account {}, "Annuler" }
        }
    }
}
