use dioxus::prelude::*;

use crate::{
    api::db::current_user::{self, GAME_HISTORY_PAGE_SIZE},
    client::{
        components::{
            feedback::{Feedback, FeedbackMessage},
            game_card::{GameCard, GameCardPlayer, GameCardVariant},
            page_switcher::PageSwitcher,
        },
        route::Route,
    },
};

#[component]
pub fn History() -> Element {
    let mut current_page = use_signal(|| 0);

    rsx! {
        div { class: "history-container route-container",
            h1 { "Historique" }

            GameList {
                current_page,
                on_page_change: move |value| current_page.set(value),
            }
        }
    }
}

#[component]
fn GameList(current_page: ReadSignal<u64>, on_page_change: EventHandler<u64>) -> Element {
    let nav = use_navigator();
    let mut refresh = use_signal(|| 0u64);
    let mut retrying = use_signal(|| false);
    let cards_resource = use_resource(move || {
        let p = current_page();
        let _ = refresh();
        async move { current_user::get_game_history(p).await }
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
                Feedback { message: Some(FeedbackMessage::info("Aucune partie jouée")) }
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
                            variant: GameCardVariant::History,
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
