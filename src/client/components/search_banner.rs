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
        div {
            class: "search-banner",
            onkeydown: move |event: KeyboardEvent| {
                if show_sort_menu() && event.key() == Key::Escape {
                    event.prevent_default();
                    show_sort_menu.set(false);
                    focus_sort_trigger();
                }
            },
            div { class: "banner",
                SearchInput {
                    value: search.value(),
                    placeholder: "Rechercher...".to_string(),
                    aria_label: "Rechercher un joueur".to_string(),
                    on_input: move |value| search.set_input(value),
                    on_clear: move |_| search.clear(),
                }

                button {
                    id: "leaderboard-sort-trigger",
                    class: if sort_active { "sort-button active" } else { "sort-button" },
                    r#type: "button",
                    aria_label: "Trier le classement",
                    aria_expanded: show_sort_menu(),
                    aria_controls: "leaderboard-sort-menu",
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

            if show_sort_menu() {
                div {
                    class: "sort-menu-backdrop",
                    aria_hidden: "true",
                    onclick: move |_| show_sort_menu.set(false),
                }
            }
            div {
                class: "sort-menu",
                id: "leaderboard-sort-menu",
                role: "group",
                aria_label: "Trier le classement",
                hidden: !show_sort_menu(),
                ActionButton {
                    class: "sort-menu-item".to_string(),
                    label: "Elo".to_string(),
                    selected: current_sort_method == LeaderboardSortMethod::Elo,
                    onclick: move |_| {
                        on_sort_change.call(LeaderboardSortMethod::Elo);
                        show_sort_menu.set(false);
                        focus_sort_trigger();
                    },
                }
                ActionButton {
                    class: "sort-menu-item".to_string(),
                    label: "Parties jouées".to_string(),
                    selected: current_sort_method == LeaderboardSortMethod::GamesPlayed,
                    onclick: move |_| {
                        on_sort_change.call(LeaderboardSortMethod::GamesPlayed);
                        show_sort_menu.set(false);
                        focus_sort_trigger();
                    },
                }
                ActionButton {
                    class: "sort-menu-item".to_string(),
                    label: "Parties gagnées".to_string(),
                    selected: current_sort_method == LeaderboardSortMethod::GamesWon,
                    onclick: move |_| {
                        on_sort_change.call(LeaderboardSortMethod::GamesWon);
                        show_sort_menu.set(false);
                        focus_sort_trigger();
                    },
                }
                ActionButton {
                    class: "sort-menu-item".to_string(),
                    label: "Ratio de victoires".to_string(),
                    selected: current_sort_method == LeaderboardSortMethod::WinRatio,
                    onclick: move |_| {
                        on_sort_change.call(LeaderboardSortMethod::WinRatio);
                        show_sort_menu.set(false);
                        focus_sort_trigger();
                    },
                }
            }
        }
    }
}

fn focus_sort_trigger() {
    #[cfg(all(target_arch = "wasm32", feature = "web"))]
    {
        use wasm_bindgen::JsCast;

        if let Some(element) = web_sys::window()
            .and_then(|window| window.document())
            .and_then(|document| document.get_element_by_id("leaderboard-sort-trigger"))
            .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok())
        {
            let _ = element.focus();
        }
    }
}
