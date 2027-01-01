//! Carte de statistique partagée entre le compte, le classement et la modération.

use dioxus::prelude::*;

use crate::client::components::icons::{
    IconBrokenHeart, IconHash, IconPercent, IconTotal, IconTrophy,
};

/// Teinte sémantique appliquée à la valeur (et à l'icône) d'une statistique.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StatAccent {
    #[default]
    Default,
    Elo,
    Rank,
    RankMuted,
    GamesPlayed,
    GamesWon,
    GamesLost,
    GamesLostAccent,
    WinRatio,
    WinRatioMuted,
}

impl StatAccent {
    fn class(self) -> &'static str {
        match self {
            Self::Default => "",
            Self::Elo => "stat-accent-elo",
            Self::Rank => "stat-accent-rank",
            Self::RankMuted => "stat-accent-rank-muted",
            Self::GamesPlayed => "stat-accent-games-played",
            Self::GamesWon => "stat-accent-games-won",
            Self::GamesLost => "stat-accent-games-lost",
            Self::GamesLostAccent => "stat-accent-games-lost-accent",
            Self::WinRatio => "stat-accent-win-ratio",
            Self::WinRatioMuted => "stat-accent-win-ratio-muted",
        }
    }
}

/// Icône optionnelle d'une statistique.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatIcon {
    Rank,
    GamesPlayed,
    GamesWon,
    GamesLost,
    WinRatio,
}

/// Disposition de la statistique selon sa hiérarchie dans la page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StatVariant {
    /// Étiquette au-dessus de la valeur, alignée à droite (modération).
    #[default]
    Stacked,
    /// Statistique mise en avant dans une grille (compte).
    Primary,
    /// Statistique secondaire dans une grille (compte).
    Secondary,
    /// Icône et valeur compactes, étiquette réservée aux lecteurs d'écran (classement).
    Compact,
}

#[component]
pub fn StatTile(
    label: String,
    value: String,
    #[props(default)] icon: Option<StatIcon>,
    #[props(default)] accent: StatAccent,
    #[props(default)] variant: StatVariant,
    #[props(default)] glow: bool,
) -> Element {
    let variant_class = match variant {
        StatVariant::Stacked => "stacked",
        StatVariant::Primary => "primary",
        StatVariant::Secondary => "secondary",
        StatVariant::Compact => "compact",
    };
    let accent_class = accent.class();
    let glow_class = if glow { " cool-glow" } else { "" };

    rsx! {
        span { class: "stat-tile stat-tile-{variant_class} {accent_class}",
            span { class: "stat-tile-label", "{label}" }
            if let Some(icon) = icon {
                span { class: "stat-tile-icon{glow_class}",
                    { match icon {
                        StatIcon::Rank => rsx! { IconHash {} },
                        StatIcon::GamesPlayed => rsx! { IconTotal {} },
                        StatIcon::GamesWon => rsx! { IconTrophy {} },
                        StatIcon::GamesLost => rsx! { IconBrokenHeart {} },
                        StatIcon::WinRatio => rsx! { IconPercent {} },
                    } }
                }
            }
            span { class: "stat-tile-value{glow_class}", "{value}" }
        }
    }
}
