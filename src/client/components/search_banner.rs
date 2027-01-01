use dioxus::prelude::*;

use crate::{
    api::db::global::LeaderboardSortMethod,
    client::{
        components::{
            action_button::ActionButton,
            icons::{IconReload, IconSort},
            search_input::SearchInput,
        },
        hooks::use_debounced_search,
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
    let mut search = use_debounced_search(on_search);
    let sort_active = current_sort_method != LeaderboardSortMethod::Elo;
    rsx! {
        div { class: "search-banner",
            div { class: "banner",
                SearchInput {
                    value: search.value(),
                    placeholder: "Rechercher...".to_string(),
                    aria_label: "Rechercher un joueur".to_string(),
                    on_input: move |value| search.set_input(value),
                    on_clear: move |_| search.clear(),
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
