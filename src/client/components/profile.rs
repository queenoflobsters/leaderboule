//! En-tête et statistiques de profil partagés entre le compte et la page utilisateur.

use dioxus::prelude::*;

use crate::{
    api::utils,
    client::components::{
        icons::IconAccount,
        stat_tile::{StatAccent, StatIcon, StatTile, StatVariant},
    },
};

#[component]
pub fn AccountTitle(username: String, member_since: u64) -> Element {
    let date = utils::format_date(member_since);
    rsx! {
        header { class: "account-header",
            IconAccount { class: "account-icon".to_string() }
            h1 { class: "username-title",
                {username}
            }
            p { class: "member-since-title",
                "Membre depuis {date}"
            }
        }
    }
}

#[component]
pub fn ProfileStats(
    elo: u64,
    best_elo: u64,
    games_played: u64,
    games_won: u64,
    games_lost: u64,
    win_ratio: f32,
    rank: Option<u64>,
) -> Element {
    rsx! {
        div { class: "profile-container stats-container",
            StatTile {
                label: "Elo".to_string(),
                value: elo.to_string(),
                variant: StatVariant::Primary,
                accent: StatAccent::Elo,
                glow: true,
            }
            StatTile {
                label: "Record".to_string(),
                value: best_elo.to_string(),
                variant: StatVariant::Secondary,
                accent: StatAccent::Elo,
                glow: true,
            }
            StatTile {
                label: "Classement".to_string(),
                value: rank.unwrap_or(0).to_string(),
                variant: StatVariant::Secondary,
                icon: Some(StatIcon::Rank),
                accent: StatAccent::Rank,
                glow: true,
            }
        }
        div { class: "profile-container stats-container",
            StatTile {
                label: "Parties jouées".to_string(),
                value: games_played.to_string(),
                variant: StatVariant::Primary,
                icon: Some(StatIcon::GamesPlayed),
                accent: StatAccent::GamesPlayed,
                glow: true,
            }
            StatTile {
                label: "Gagnées".to_string(),
                value: games_won.to_string(),
                variant: StatVariant::Secondary,
                icon: Some(StatIcon::GamesWon),
                accent: StatAccent::GamesWon,
                glow: true,
            }
            StatTile {
                label: "Perdues".to_string(),
                value: games_lost.to_string(),
                variant: StatVariant::Secondary,
                icon: Some(StatIcon::GamesLost),
                accent: StatAccent::GamesLostAccent,
                glow: true,
            }
            StatTile {
                label: "Ratio".to_string(),
                value: format!("{win_ratio:.1}"),
                variant: StatVariant::Secondary,
                icon: Some(StatIcon::WinRatio),
                accent: StatAccent::WinRatio,
                glow: true,
            }
        }
    }
}
