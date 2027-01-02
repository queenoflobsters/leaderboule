//! Carte utilisateur partagée entre le classement et la modération.

use dioxus::prelude::*;

#[component]
pub fn UserCard(
    username: String,
    elo: i64,
    #[props(default)] class: String,
    #[props(default)] badges: Option<Element>,
    #[props(default)] meta: Option<Element>,
    #[props(default)] stats: Option<Element>,
    #[props(default)] rank: Option<Element>,
) -> Element {
    rsx! {
        div { class: "card {class}",
            div { class: "player-identity",
                div { class: "player-name-line",
                    div { class: "player-username", "{username}" }
                    if let Some(badges) = badges {
                        {badges}
                    }
                }
                if let Some(meta) = meta {
                    div { class: "player-meta", {meta} }
                }
            }
            div { class: "player-elo", "{elo}" }
            if let Some(stats) = stats {
                div { class: "player-stats", {stats} }
            }
            if let Some(rank) = rank {
                div { class: "player-rank", {rank} }
            }
        }
    }
}
