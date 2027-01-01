use crate::{
    api::db::global::{self, LeaderboardSortMethod, LeaderboardUserCard},
    client::{
        components::{
            icons::{IconBrokenHeart, IconHash, IconPercent, IconTotal, IconTrophy},
            page_switcher::PageSwitcher,
            search_banner::SearchBanner,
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
                SuspenseBoundary {
                    fallback: |_| rsx! { p { class: "abnormal-state-message", "Patience..." } },
                    UserCardsList { search_query, sort_method, current_page, refresh_count,  }
                }
            }

            PageSwitcher {
                current_page: current_page(),
                current_page_change: move |val| current_page.set(val)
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
) -> Element {
    let nav = use_navigator();
    let cards_resource = use_server_future(move || {
        let _ = refresh_count();
        let q = search_query();
        let s = sort_method();
        let p = current_page();
        async move { global::get_leaderboard_cards(q, s, p).await }
    })?;
    use_effect(move || {
        if let Some(Err(error)) = cards_resource() {
            if error.requires_login() {
                nav.replace(Route::Login);
            }
        }
    });
    let do_podium = search_query().is_empty() && current_page() == 0;
    match cards_resource() {
        Some(Ok(page)) if page.items.is_empty() => rsx! {
            p { class: "abnormal-state-message", "Aucun joueur trouvé"}
        },
        Some(Ok(page)) => rsx! {
            for (i, user) in page.items.iter().enumerate() {{
                let use_index = if do_podium { Some(i) } else { None };
                rsx! {UserCard { key: "{user.username}", use_index, user: user.clone() }}
            }}
        },
        Some(Err(error)) => rsx! {
            p { class: "abnormal-state-message", role: "alert", "{error}" }
        },
        None => rsx! {
            p { class: "abnormal-state-message", "Patience..." }
        },
    }
}

#[component]
fn UserCard(use_index: Option<usize>, user: LeaderboardUserCard) -> Element {
    let podium_class = match use_index {
        Some(0) => "first",
        Some(1) => "second",
        Some(2) => "third",
        _ => "",
    };

    rsx! {
        div { class: "card {podium_class}",
            div { class: "player-username", "{user.username}" }
            div { class: "player-elo", "{user.elo}" }
            div { class: "player-stats",
                span { class: "stat-container games-won",
                    IconTrophy {}
                    "{user.games_won}"
                }
                span { class: "stat-container games-lost",
                    IconBrokenHeart {}
                    "{user.games_lost}"
                }
                span { class: "stat-container games-played",
                    IconTotal {}
                    "{user.games_played}"
                }
                span { class: "stat-container ratio",
                    IconPercent {}
                    "{user.win_ratio:.1}"
                }
            }
            div { class : "player-rank",
                IconHash {}
                "{user.rank.unwrap_or(0)}"
            }
        }
    }
}
