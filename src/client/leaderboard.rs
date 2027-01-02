use crate::{
    api::db::global::{self, LeaderboardSortMethod, LEADERBOARD_PAGE_SIZE},
    client::{
        components::{
            feedback::{Feedback, FeedbackMessage},
            page_switcher::PageSwitcher,
            search_banner::SearchBanner,
            stat_tile::{StatAccent, StatIcon, StatTile, StatVariant},
            user_card::UserCard,
        },
        route::Route,
    },
};
use dioxus::prelude::*;

#[component]
pub fn Leaderboard() -> Element {
    let mut refresh_count = use_signal(|| 0);
    let mut search_query = use_signal(String::new);
    let mut sort_method = use_signal(|| LeaderboardSortMethod::Elo);
    let mut current_page = use_signal(|| 0);

    rsx! {
        div { class: "leaderboard-container route-container",
            h1 { "Classement" }

            SearchBanner {
                current_sort_method: sort_method(),
                on_search: move |query| {
                    current_page.set(0);
                    search_query.set(query);
                },
                on_sort_change: move |new_sort| {
                    current_page.set(0);
                    sort_method.set(new_sort);
                },
                on_refresh: move |_| {
                    refresh_count += 1;
                },
            }

            div { class: "cards",
                UserCardsList {
                    search_query,
                    sort_method,
                    current_page,
                    refresh_count,
                    on_page_change: move |value| current_page.set(value),
                }
            }
        }
    }
}

#[component]
fn UserCardsList(
    search_query: ReadSignal<String>,
    current_page: ReadSignal<u64>,
    sort_method: ReadSignal<LeaderboardSortMethod>,
    refresh_count: ReadSignal<u64>,
    on_page_change: EventHandler<u64>,
) -> Element {
    let nav = use_navigator();
    let cards_resource = use_resource(move || {
        let _ = refresh_count();
        let q = search_query();
        let s = sort_method();
        let p = current_page();
        async move { global::get_leaderboard_cards(q, s, p).await }
    });
    use_effect(move || {
        if let Some(Err(error)) = cards_resource() {
            if error.requires_login() {
                nav.replace(Route::Login);
            }
        }
    });
    let do_podium = search_query().is_empty() && current_page() == 0;
    match cards_resource() {
        Some(Ok(page)) => {
            let total = page.total;
            let items = page.items;
            rsx! {
                if items.is_empty() {
                    Feedback { message: Some(FeedbackMessage::info("Aucun joueur trouvé")) }
                } else {
                    for (i, user) in items.into_iter().enumerate() {
                        {
                            let podium_class = if do_podium {
                                match i {
                                    0 => "first",
                                    1 => "second",
                                    2 => "third",
                                    _ => "",
                                }
                            } else {
                                ""
                            };
                            let profile_route = Route::UserPage {
                                username: user.username.clone(),
                            };
                            rsx! {
                                Link {
                                    key: "{user.username}",
                                    class: "user-card-link",
                                    to: profile_route,
                                    UserCard {
                                        class: podium_class,
                                        username: user.username,
                                        elo: user.elo as i64,
                                        rank: rsx! {
                                            StatTile {
                                                label: "Classement".to_string(),
                                                value: user.rank.unwrap_or(0).to_string(),
                                                icon: Some(StatIcon::Rank),
                                                accent: StatAccent::RankMuted,
                                                variant: StatVariant::Compact,
                                            }
                                        },
                                        stats: rsx! {
                                            StatTile {
                                                label: "Gagnées".to_string(),
                                                value: user.games_won.to_string(),
                                                icon: Some(StatIcon::GamesWon),
                                                accent: StatAccent::GamesWon,
                                                variant: StatVariant::Compact,
                                            }
                                            StatTile {
                                                label: "Perdues".to_string(),
                                                value: user.games_lost.to_string(),
                                                icon: Some(StatIcon::GamesLost),
                                                accent: StatAccent::GamesLost,
                                                variant: StatVariant::Compact,
                                            }
                                            StatTile {
                                                label: "Parties jouées".to_string(),
                                                value: user.games_played.to_string(),
                                                icon: Some(StatIcon::GamesPlayed),
                                                accent: StatAccent::GamesPlayed,
                                                variant: StatVariant::Compact,
                                            }
                                            StatTile {
                                                label: "Ratio de victoires".to_string(),
                                                value: format!("{:.1}", user.win_ratio),
                                                icon: Some(StatIcon::WinRatio),
                                                accent: StatAccent::WinRatioMuted,
                                                variant: StatVariant::Compact,
                                            }
                                        },
                                    }
                                }
                            }
                        }
                    }
                }
                PageSwitcher {
                    current_page: current_page(),
                    total,
                    page_size: LEADERBOARD_PAGE_SIZE,
                    current_page_change: move |value| on_page_change.call(value),
                }
            }
        }
        Some(Err(error)) => rsx! {
            Feedback { message: Some(error.into()) }
        },
        None => rsx! {
            Feedback { message: Some(FeedbackMessage::loading("Patience...")) }
        },
    }
}
