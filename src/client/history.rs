use dioxus::prelude::*;

use crate::{
    api::db::current_user,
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

            SuspenseBoundary {
                fallback: |_| rsx! {
                    Feedback { message: Some(FeedbackMessage::loading("Patience...")) }
                },
                GameList { current_page }

            }

            PageSwitcher {
                current_page: *current_page.read(),
                current_page_change: move |val| current_page.set(val)
            }
        }
    }
}

#[component]
fn GameList(current_page: ReadSignal<u64>) -> Element {
    let nav = use_navigator();
    let cards_resource = use_server_future(move || {
        let p = current_page();
        async move { current_user::get_game_history(p).await }
    })?;
    use_effect(move || {
        if let Some(Err(error)) = cards_resource() {
            if error.requires_login() {
                nav.replace(Route::Login);
            }
        }
    });
    match cards_resource() {
        Some(Ok(page)) if page.items.is_empty() => rsx! {
            Feedback { message: Some(FeedbackMessage::info("Aucune partie jouée")) }
        },
        Some(Ok(page)) => rsx! {
            for game in &page.items {{
                let winning_players = game
                    .won_players
                    .iter()
                    .map(|player| GameCardPlayer::new(player.username.clone(), player.elo_change))
                    .collect::<Vec<_>>();
                let losing_players = game
                    .lost_players
                    .iter()
                    .map(|player| GameCardPlayer::new(player.username.clone(), player.elo_change))
                    .collect::<Vec<_>>();
                rsx! {
                    GameCard {
                        key: "{game.played_at}",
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
        },
        Some(Err(error)) => rsx! {
            Feedback { message: Some(error.into()) }
        },
        None => rsx! {
            Feedback { message: Some(FeedbackMessage::loading("Patience...")) }
        },
    }
}
