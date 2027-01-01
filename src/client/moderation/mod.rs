//! Interface d'administration et de modération.
//!
//! Toutes les pages sont protégées côté client par le layout partagé
//! `ModerationLayout` (garde `AdminOnly`) et côté serveur par
//! `access::require_admin`. Le middleware HTTP ajoute une troisième barrière
//! pour les appels directs aux server functions et les navigations de page.

mod editor;
mod games;
mod history;
mod hub;
mod sanctions;
mod users;

use dioxus::{prelude::*, router::Navigator};

use crate::{
    api::error::AppError,
    client::{
        access::AccessContext,
        components::feedback::{Feedback, FeedbackMessage},
        page_not_found::PageNotFound,
        route::Route,
    },
};

pub use editor::ModerationGamePage;
pub use games::ModerationGames;
pub use history::ModerationHistory;
pub use hub::Moderation;
pub use users::{ModerationUser, ModerationUsers};

/// Redirige vers la connexion lorsqu'une erreur serveur l'exige.
fn redirect_if_login_required(nav: Navigator, error: &AppError) {
    if error.requires_login() {
        nav.replace(Route::Login);
    }
}

fn short_id(id: &str) -> String {
    id.chars().take(8).collect()
}

/// Garde de route côté client : un non-admin voit la 404.
#[component]
fn AdminOnly(children: Element) -> Element {
    let access = use_context::<AccessContext>().current();

    match access {
        Some(Ok(info)) if info.is_admin => rsx! { {children} },
        Some(Ok(_)) => rsx! { PageNotFound { segments: vec![], animated: false } },
        Some(Err(error)) if error.is_forbidden() => rsx! {
            PageNotFound { segments: vec![], animated: false }
        },
        Some(Err(error)) if error.requires_login() => rsx! {
            Feedback { message: Some(FeedbackMessage::loading("Redirection vers la connexion...")) }
        },
        Some(Err(error)) if error.is_retryable() => rsx! {
            Feedback { message: Some(error.into()) }
        },
        Some(Err(error)) => rsx! {
            Feedback { message: Some(error.into()) }
        },
        None => rsx! {
            Feedback { message: Some(FeedbackMessage::loading("Vérification des droits...")) }
        },
    }
}

/// Layout partagé des routes de modération : la garde admin est montée une
/// seule fois pour toutes les pages enfants.
#[component]
pub fn ModerationLayout() -> Element {
    rsx! {
        AdminOnly {
            Outlet::<Route> {}
        }
    }
}
