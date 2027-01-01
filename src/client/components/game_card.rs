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

/// Présentation d'une carte de partie selon la page hôte.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GameCardVariant {
    /// Historique : pas d'en-têtes d'équipe, séparateur et variations d'Elo brutes.
    #[default]
    History,
    /// Modération : équipes titrées, puces et variations d'Elo signées.
    Moderation,
}

/// Ligne de joueur partagée (nom et variation d'Elo signée).
#[component]
pub fn GamePlayerRow(
    player: GameCardPlayer,
    won: bool,
    #[props(default)] variant: GameCardVariant,
) -> Element {
    let row_class = match (variant, won) {
        (GameCardVariant::History, _) => "game-player-row",
        (GameCardVariant::Moderation, true) => "game-player-row game-player-row-chip won",
        (GameCardVariant::Moderation, false) => "game-player-row game-player-row-chip lost",
    };
    let elo_span_class = match (variant, won) {
        (GameCardVariant::History, true) => "game-player-elo elo gain cool-glow",
        (GameCardVariant::History, false) => "game-player-elo elo loss cool-glow",
        (GameCardVariant::Moderation, _) => "game-player-elo",
    };
    let elo_text = match variant {
        GameCardVariant::History => player.elo_change.to_string(),
        GameCardVariant::Moderation => format!("{:+}", player.elo_change),
    };

    rsx! {
        div { class: row_class,
            span { class: "game-player-name", "{player.username}" }
            span { class: elo_span_class,
                if variant == GameCardVariant::History {
                    if won {
                        IconArrowUp {}
                    } else {
                        IconArrowDown {}
                    }
                }
                "{elo_text}"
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
    #[props(default)] variant: GameCardVariant,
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
    let card_class = match variant {
        GameCardVariant::History => "game-card",
        GameCardVariant::Moderation => "game-card game-card-moderation",
    };
    let is_moderation = variant == GameCardVariant::Moderation;
    let player_list_class = if is_moderation {
        "game-card-player-list game-card-player-list-chips"
    } else {
        "game-card-player-list"
    };

    rsx! {
        article { class: card_class,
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
                    if is_moderation {
                        span { class: "game-card-team-title", "Gagnants" }
                    }
                    div { class: player_list_class,
                        for player in winning_players.iter() {
                            GamePlayerRow {
                                key: "{player.username}",
                                player: player.clone(),
                                won: true,
                                variant,
                            }
                        }
                    }
                }
                if !is_moderation {
                    hr { class: "game-card-separator" }
                }
                div { class: "game-card-team lost",
                    if is_moderation {
                        span { class: "game-card-team-title", "Perdants" }
                    }
                    div { class: player_list_class,
                        for player in losing_players.iter() {
                            GamePlayerRow {
                                key: "{player.username}",
                                player: player.clone(),
                                won: false,
                                variant,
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
