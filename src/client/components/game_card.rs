//! Carte de partie partagée entre l'historique et la modération.

use dioxus::prelude::*;

use crate::{
    api::utils,
    client::components::icons::{IconArrowDown, IconArrowUp},
};

/// Joueur d'une partie avec sa variation d'Elo.
#[derive(Clone, Debug, PartialEq)]
pub struct GameCardPlayer {
    pub username: String,
    pub elo_change: i64,
}

impl GameCardPlayer {
    pub fn new(username: impl Into<String>, elo_change: i64) -> Self {
        Self {
            username: username.into(),
            elo_change,
        }
    }
}

/// Ligne de joueur partagée (nom et variation d'Elo signée).
#[component]
pub fn GamePlayerRow(player: GameCardPlayer, won: bool) -> Element {
    let elo_span_class = if won {
        "game-player-elo elo gain cool-glow"
    } else {
        "game-player-elo elo loss cool-glow"
    };

    rsx! {
        div { class: "game-player-row",
            span { class: "game-player-name", "{player.username}" }
            span { class: elo_span_class,
                if won {
                    IconArrowUp {}
                } else {
                    IconArrowDown {}
                }
                "{player.elo_change}"
            }
        }
    }
}

/// Carte de partie présentable, sans logique de page.
#[component]
pub fn GameCard(
    won_score: u64,
    lost_score: u64,
    played_at: u64,
    winning_players: Vec<GameCardPlayer>,
    losing_players: Vec<GameCardPlayer>,
    #[props(default)] recorded_by: Option<String>,
    #[props(default)] own_elo_change: Option<i64>,
    #[props(default)] header_id: Option<String>,
    #[props(default)] actions: Option<Element>,
    #[props(default)] footer: Option<Element>,
) -> Element {
    let played_at_str = utils::format_date_and_hour(played_at);
    let own_elo_class = own_elo_change
        .map(|change| {
            if change > 0 {
                "elo gain cool-glow"
            } else {
                "elo loss cool-glow"
            }
        })
        .unwrap_or_default();

    rsx! {
        article { class: "game-card",
            div { class: "game-card-banner",
                div { class: "game-card-headline",
                    if let Some(change) = own_elo_change {
                        div { class: "game-card-elo-change {own_elo_class}",
                            if change > 0 {
                                IconArrowUp {}
                            } else {
                                IconArrowDown {}
                            }
                            "{change}"
                        }
                    }
                    div { class: "game-card-score", "{won_score} - {lost_score}" }
                }
                if let Some(actions) = actions {
                    div { class: "game-card-actions", {actions} }
                }
                div { class: "game-card-time",
                    "{played_at_str}"
                    if let Some(recorded_by) = recorded_by {
                        " · par {recorded_by}"
                    }
                    if let Some(header_id) = header_id {
                        span { class: "game-card-id", "#{header_id}" }
                    }
                }
            }
            div { class: "game-card-teams",
                div { class: "game-card-team won",
                    div { class: "game-card-player-list",
                        for player in winning_players.iter() {
                            GamePlayerRow {
                                key: "{player.username}",
                                player: player.clone(),
                                won: true,
                            }
                        }
                    }
                }
                hr { class: "game-card-separator" }
                div { class: "game-card-team lost",
                    div { class: "game-card-player-list",
                        for player in losing_players.iter() {
                            GamePlayerRow {
                                key: "{player.username}",
                                player: player.clone(),
                                won: false,
                            }
                        }
                    }
                }
            }
            if let Some(footer) = footer {
                div { class: "game-card-footer", {footer} }
            }
        }
    }
}
