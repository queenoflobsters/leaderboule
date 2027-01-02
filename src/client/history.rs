use dioxus::prelude::*;

use crate::{
    api::db::current_user::{self, GameHistorySortMethod, GAME_HISTORY_PAGE_SIZE},
    client::{
        components::{
            feedback::{Feedback, FeedbackMessage},
            filter_button::FilterButton,
            game_card::{GameCard, GameCardPlayer},
            page_switcher::PageSwitcher,
            search_input::SearchInput,
        },
        hooks::use_debounced_search,
        route::Route,
    },
};

#[component]
pub fn History() -> Element {
    let mut current_page = use_signal(|| 0);
    let mut sort_method = use_signal(|| GameHistorySortMethod::MostRecent);
    let on_search_change = use_callback(move |_: String| current_page.set(0));
    let mut search = use_debounced_search(on_search_change);
    let search_query = search.query();

    rsx! {
        div { class: "history-container route-container",
            h1 { "Historique" }

            div { class: "history-toolbar",
                SearchInput {
                    value: search.value(),
                    placeholder: "Rechercher par joueur...".to_string(),
                    aria_label: "Rechercher une partie par joueur".to_string(),
                    on_input: move |value| search.set_input(value),
                    on_clear: move |_| search.clear(),
                }
                div {
                    class: "history-sort-filters",
                    role: "group",
                    aria_label: "Trier les parties",
                    FilterButton {
                        label: "Plus récentes".to_string(),
                        active: sort_method() == GameHistorySortMethod::MostRecent,
                        onclick: move |_| {
                            current_page.set(0);
                            sort_method.set(GameHistorySortMethod::MostRecent);
                        },
                    }
                    FilterButton {
                        label: "Plus anciennes".to_string(),
                        active: sort_method() == GameHistorySortMethod::MostAncient,
                        onclick: move |_| {
                            current_page.set(0);
                            sort_method.set(GameHistorySortMethod::MostAncient);
                        },
                    }
                    FilterButton {
                        label: "Plus d'Elo gagné".to_string(),
                        active: sort_method() == GameHistorySortMethod::MostEloGained,
                        onclick: move |_| {
                            current_page.set(0);
                            sort_method.set(GameHistorySortMethod::MostEloGained);
                        },
                    }
                    FilterButton {
                        label: "Moins d'Elo gagné".to_string(),
                        active: sort_method() == GameHistorySortMethod::LeastEloGained,
                        onclick: move |_| {
                            current_page.set(0);
                            sort_method.set(GameHistorySortMethod::LeastEloGained);
                        },
                    }
                }
            }

            GameList {
                search_query,
                sort_method,
                current_page,
                on_page_change: move |value| current_page.set(value),
            }
        }
    }
}

#[component]
fn GameList(
    search_query: ReadSignal<String>,
    sort_method: ReadSignal<GameHistorySortMethod>,
    current_page: ReadSignal<u64>,
    on_page_change: EventHandler<u64>,
) -> Element {
    let nav = use_navigator();
    let mut refresh = use_signal(|| 0u64);
    let mut retrying = use_signal(|| false);
    let cards_resource = use_resource(move || {
        let p = current_page();
        let q = search_query();
        let s = sort_method();
        let _ = refresh();
        async move { current_user::get_game_history(q, s, p).await }
    });
    let cards_state = cards_resource.state();
    use_effect(move || {
        if cards_state() != UseResourceState::Pending {
            retrying.set(false);
        }
    });
    use_effect(move || {
        if let Some(Err(error)) = cards_resource() {
            if error.requires_login() {
                nav.replace(Route::Login);
            }
        }
    });
    match cards_resource() {
        Some(Ok(page)) => rsx! {
            if page.items.is_empty() {
                if search_query().is_empty() {
                    Feedback { message: Some(FeedbackMessage::info("Aucune partie jouée")) }
                } else {
                    Feedback { message: Some(FeedbackMessage::info("Aucune partie trouvée")) }
                }
            } else {
                for (index, game) in page.items.into_iter().enumerate() {{
                    let winning_players = game
                        .won_players
                        .into_iter()
                        .map(|player| GameCardPlayer::new(player.username, player.elo_change))
                        .collect::<Vec<_>>();
                    let losing_players = game
                        .lost_players
                        .into_iter()
                        .map(|player| GameCardPlayer::new(player.username, player.elo_change))
                        .collect::<Vec<_>>();
                    rsx! {
                        GameCard {
                            key: "{game.played_at}-{index}",
                            won_score: game.won_score,
                            lost_score: game.lost_score,
                            played_at: game.played_at,
                            winning_players,
                            losing_players,
                            own_elo_change: Some(game.elo_change),
                        }
                    }
                }}
            }
            PageSwitcher {
                current_page: current_page(),
                total: page.total,
                page_size: GAME_HISTORY_PAGE_SIZE,
                current_page_change: move |value| on_page_change.call(value),
            }
        },
        Some(Err(error)) => rsx! {
            Feedback { message: Some(error.into()) }
            button {
                class: "important-button",
                r#type: "button",
                disabled: retrying(),
                onclick: move |_| {
                    if *retrying.peek() {
                        return;
                    }
                    retrying.set(true);
                    refresh += 1;
                },
                if retrying() { "Chargement..." } else { "Réessayer" }
            }
        },
        None => rsx! {
            Feedback { message: Some(FeedbackMessage::loading("Patience...")) }
        },
    }
}
