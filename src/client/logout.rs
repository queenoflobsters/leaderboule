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
    let mut error = use_signal(|| Option::<FeedbackMessage>::None);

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
                    error.set(Some(err.into()));
                    loading.set(false);
                }
            }
        });
    };

    rsx! {
        div { class: "logout-container route-container",
            p { "Voulez-vous vraiment vous déconnecter ?" }
            Feedback { message: error() }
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
