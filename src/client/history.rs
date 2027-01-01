use dioxus::prelude::*;

use crate::{
    api::{
        db::current_user::{self, GameSearchItem},
        utils,
    },
    client::{
        components::{
            feedback::{Feedback, FeedbackMessage},
            icons::{IconArrowDown, IconArrowUp},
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
                rsx! { GameCard { key: "{game.played_at}", game: game.clone() }}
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

#[component]
fn GameCard(game: GameSearchItem) -> Element {
    let played_at_str = utils::format_date_and_hour(game.played_at);
    let self_elo_change_class = if game.elo_change > 0 {
        "elo gain cool-glow"
    } else {
        "elo loss cool-glow"
    };
    rsx! {
        div { class: "game-card",
            div { class: "game-card-banner",
                div { class: "game-card-elo-change {self_elo_change_class}",
                    if game.elo_change > 0 {
                        IconArrowUp {}
                    } else {
                        IconArrowDown {}
                    }
                    "{game.elo_change}"
                }
                div { class: "game-card-score",
                    "{game.won_score}  -  {game.lost_score}"
                }
                div { class: "game-card-time",
                    "{played_at_str}"
                }
            }
            div { class: "game-card-players-list",
                for p in &game.won_players {
                    {rsx! {
                        // div { class: "players-entry won",
                        div { class: "players-entry",
                            div { "{p.username}" }
                            div { class: "players-elo-change elo gain cool-glow",
                                IconArrowUp {}
                                "{p.elo_change}"
                            }
                        }
                    }}
                }
                hr { class: "players-list-separator" }
                for p in &game.lost_players {
                    {rsx! {
                        // div { class: "players-entry lost",
                        div { class: "players-entry",
                            div {  "{p.username}" }
                            div { class: "players-elo-change elo loss cool-glow",
                                IconArrowDown {}
                                "{p.elo_change}"
                            }
                        }
                    }}
                }
            }
        }
    }
}
