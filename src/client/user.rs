use dioxus::prelude::*;

use crate::{
    api::db::{
        current_user::GAME_HISTORY_PAGE_SIZE,
        global::{self, PublicUserProfile},
    },
    client::{
        components::{
            feedback::{Feedback, FeedbackMessage},
            game_card::{GameCard, GameCardPlayer},
            page_switcher::{should_show_switcher, PageSwitcher},
            profile::{AccountTitle, ProfileStats},
        },
        route::Route,
    },
};

#[component]
pub fn UserPage(username: String) -> Element {
    rsx! {
        UserContent { key: "{username}", username }
    }
}

#[component]
fn UserContent(username: String) -> Element {
    let nav = use_navigator();
    let mut refresh = use_signal(|| 0u64);
    let mut retrying = use_signal(|| false);
    let profile_resource = use_resource(use_reactive!(|username| {
        let _ = refresh();
        async move { global::get_public_profile(username).await }
    }));
    let profile_state = profile_resource.state();

    use_effect(move || {
        if profile_state() != UseResourceState::Pending {
            retrying.set(false);
        }
    });
    use_effect(move || {
        if let Some(Err(error)) = profile_resource() {
            if error.requires_login() {
                nav.replace(Route::Login);
            }
        }
    });

    match profile_resource() {
        Some(Ok(profile)) => rsx! {
            UserProfileContent { profile }
        },
        Some(Err(error)) => {
            let requires_login = error.requires_login();
            let message = if requires_login {
                FeedbackMessage::loading("Redirection vers la connexion...")
            } else {
                FeedbackMessage::error(error.to_string())
            };
            rsx! {
                div { class: "account-container route-container",
                    h1 { class: "username-title", "{username}" }
                    Feedback { message: Some(message) }
                    if error.is_retryable() {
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
                    }
                }
            }
        }
        None => rsx! {
            div { class: "account-container route-container",
                Feedback { message: Some(FeedbackMessage::loading("Chargement...")) }
            }
        },
    }
}

#[component]
fn UserProfileContent(profile: PublicUserProfile) -> Element {
    rsx! {
        div { class: "account-container user-profile-container route-container",
            AccountTitle { username: profile.username.clone(), member_since: profile.member_since }
            ProfileStats {
                elo: profile.elo,
                best_elo: profile.best_elo,
                games_played: profile.games_played,
                games_won: profile.games_won,
                games_lost: profile.games_lost,
                win_ratio: profile.win_ratio,
                rank: profile.rank,
            }

            section { class: "user-history-section", aria_labelledby: "user-game-history-title",
                h2 { id: "user-game-history-title", "Historique des parties" }
                if profile.games_visible {
                    UserGameHistory {
                        key: "{profile.username}",
                        username: profile.username,
                    }
                } else {
                    Feedback { message: Some(FeedbackMessage::info("Ce joueur a choisi de masquer son historique. Ses statistiques restent visibles.")) }
                }
            }
        }
    }
}

#[component]
fn UserGameHistory(username: String) -> Element {
    let nav = use_navigator();
    let mut current_page = use_signal(|| 0u64);
    let mut refresh = use_signal(|| 0u64);
    let mut retrying = use_signal(|| false);
    let cards_resource = use_resource(use_reactive!(|username| {
        let page = current_page();
        let _ = refresh();
        async move { global::get_public_game_history(username, page).await }
    }));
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

    rsx! {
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
                            }
                        }
                    }}
                }
                if should_show_switcher(current_page(), page.total, GAME_HISTORY_PAGE_SIZE) {
                    PageSwitcher {
                        current_page: current_page(),
                        total: page.total,
                        page_size: GAME_HISTORY_PAGE_SIZE,
                        current_page_change: move |value| current_page.set(value),
                    }
                }
            },
            Some(Err(error)) => {
                let requires_login = error.requires_login();
                let message = if requires_login {
                    FeedbackMessage::loading("Redirection vers la connexion...")
                } else {
                    FeedbackMessage::error(error.to_string())
                };
                rsx! {
                    Feedback { message: Some(message) }
                    if error.is_retryable() {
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
                    }
                }
            },
            None => rsx! {
                Feedback { message: Some(FeedbackMessage::loading("Patience...")) }
            },
        }
    }
}
