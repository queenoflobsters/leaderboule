use crate::{
    api::db::current_user::{self, AccessInfo},
    client::{
        components::icons::{
            IconAccount, IconBook, IconHamburger, IconLeaderboard, IconPen, IconShield,
        },
        route::Route,
    },
};
use dioxus::prelude::*;

#[component]
pub fn Navbar() -> Element {
    let nav = use_navigator();
    let access_hook = use_server_future(current_user::get_access)?;
    use_effect(move || {
        if let Some(Err(error)) = access_hook() {
            if error.requires_login() {
                nav.replace(Route::Login);
            }
        }
    });
    let access = match access_hook() {
        Some(Ok(access)) => access,
        Some(Err(error)) => AccessInfo {
            username: error.to_string(),
            ..Default::default()
        },
        None => AccessInfo {
            username: "Chargement...".to_string(),
            ..Default::default()
        },
    };
    let username = access.username.clone();
    let is_admin = access.is_admin;
    let mut is_open = use_signal(|| false);
    let current_route = use_route::<Route>();
    let on_link_click = move |_| {
        #[cfg(target_arch = "wasm32")] // make rust-analyzer ignore the block
        #[cfg(feature = "web")]
        if let Some(window) = web_sys::window() {
            if let Ok(Some(mq)) = window.match_media("(max-width: 48rem)") {
                if mq.matches() {
                    is_open.set(false);
                }
            }
        }
    };

    rsx! {
        // Top bar fixed at top
        header { class: "top-bar",
            button {
                class: if is_open() {"hamburger open"} else {"hamburger"},
                r#type: "button",
                aria_label: "Ouvrir le menu",
                onclick: move |_| is_open.toggle(),
                IconHamburger {}
            }
            div { {current_route.title()} }
        }

        // Sliding Sidebar
        { if is_open() { rsx! {

            nav { class: "sidebar",
                div { class: "links-container normal-routes",
                    Link {
                        class: "link-entry",
                        to: Route::Leaderboard {},
                        active_class: "active-route",
                        onclick: on_link_click,
                        IconLeaderboard {}
                        {Route::Leaderboard.title()}
                    }
                    Link {
                        class: "link-entry",
                        to: Route::NewGame {},
                        active_class: "active-route",
                        onclick: on_link_click,
                        IconPen {}
                        {Route::NewGame.title()}
                    }
                    Link {
                        class: "link-entry",
                        to: Route::History {},
                        active_class: "active-route",
                        onclick: on_link_click,
                        IconBook {}
                        {Route::History.title()}
                    }
                    { if is_admin { rsx! {
                        Link {
                            class: "link-entry admin-link",
                            to: Route::Moderation {},
                            active_class: "active-route",
                            onclick: on_link_click,
                            IconShield {}
                            {Route::Moderation.title()}
                        }
                    }} else { rsx! {} } }
                }
                div { class: "links-container account-route",
                    Link {
                        class: "link-entry",
                        to: Route::Account {},
                        active_class: "active-route",
                        onclick: on_link_click,
                        IconAccount {}
                        {username}
                    }
                }
            }

        }} else { rsx! {} }}

        // Page content injected here
            main { class: if is_open() { "main-content open" } else { "main-content" },
            Outlet::<Route> {}
        }
    }
}
