use dioxus::{core::Task, prelude::*};

use crate::{
    api::db::global::LeaderboardSortMethod,
    client::components::{
        action_button::ActionButton,
        icons::{IconReload, IconSort},
    },
};

#[component]
pub fn SearchBanner(
    current_sort_method: LeaderboardSortMethod,
    on_search: EventHandler<String>,
    on_sort_change: EventHandler<LeaderboardSortMethod>,
    on_refresh: EventHandler<()>,
) -> Element {
    let mut show_sort_menu = use_signal(|| false);
    let mut debounce_task = use_signal(|| None::<Task>);
    let sort_active = current_sort_method != LeaderboardSortMethod::Elo;
    let on_input = move |evt: Event<FormData>| {
        let new_val = evt.value();
        if let Some(task) = debounce_task.take() {
            task.cancel();
        }
        let task = spawn(async move {
            #[cfg(target_arch = "wasm32")]
            gloo_timers::future::TimeoutFuture::new(300).await;
            on_search.call(new_val);
        });
        debounce_task.set(Some(task));
    };
    rsx! {
        div { class: "search-banner",
            div { class: "banner",
                input {
                    class: "search-input",
                    r#type: "search",
                    placeholder: "Rechercher...",
                    aria_label: "Rechercher un joueur",
                    oninput: on_input,
                }

                button {
                    class: if sort_active { "sort-button active" } else { "sort-button" },
                    r#type: "button",
                    aria_label: "Trier le classement",
                    onclick: move |_| show_sort_menu.toggle(),
                    IconSort { class: "banner-icon".to_string() }
                }
                button {
                    class: "reload-button",
                    r#type: "button",
                    aria_label: "Recharger le classement",
                    onclick: move |_| on_refresh(()),
                    IconReload { class: "banner-icon".to_string() }
                }
            }

            { if show_sort_menu() { rsx ! {
                div { class: "sort-menu",
                    ActionButton {
                        class: "sort-menu-item".to_string(),
                        label: "Elo".to_string(),
                        onclick: move |_| {
                            on_sort_change.call(LeaderboardSortMethod::Elo);
                            show_sort_menu.set(false);
                        },
                    }
                    ActionButton {
                        class: "sort-menu-item".to_string(),
                        label: "Parties jouées".to_string(),
                        onclick: move |_| {
                            on_sort_change.call(LeaderboardSortMethod::GamesPlayed);
                            show_sort_menu.set(false);
                        },
                    }
                    ActionButton {
                        class: "sort-menu-item".to_string(),
                        label: "Parties gagnées".to_string(),
                        onclick: move |_| {
                            on_sort_change.call(LeaderboardSortMethod::GamesWon);
                            show_sort_menu.set(false);
                        },
                    }
                    ActionButton {
                        class: "sort-menu-item".to_string(),
                        label: "Ratio de victoires".to_string(),
                        onclick: move |_| {
                            on_sort_change.call(LeaderboardSortMethod::WinRatio);
                            show_sort_menu.set(false);
                        },
                    }
                }
            }} else { rsx! {} }}
        }
    }
}
