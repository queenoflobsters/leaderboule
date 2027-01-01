use dioxus::prelude::*;

use crate::{
    api::moderation::{self, ModerationGameSummary, MODERATION_GAME_PAGE_SIZE},
    client::{
        components::{
            confirm_action::ConfirmAction,
            feedback::{Feedback, FeedbackMessage},
            game_card::{GameCard, GameCardPlayer, GameCardVariant},
            page_header::PageHeader,
            page_switcher::PageSwitcher,
            refresh_button::RefreshButton,
            search_input::SearchInput,
        },
        hooks::use_debounced_search,
        route::Route,
    },
};

use super::{redirect_if_login_required, short_id};

#[component]
pub(super) fn GameAdminCard(game: ModerationGameSummary, refresh: Signal<u64>) -> Element {
    let nav = use_navigator();
    let confirm_delete = use_signal(|| false);
    let mut loading = use_signal(|| false);
    let mut feedback = use_signal(|| Option::<FeedbackMessage>::None);
    let game_id = game.id.clone();
    let winning_players = game
        .players
        .iter()
        .filter(|player| player.won)
        .map(|player| GameCardPlayer::new(player.username.clone(), player.elo_change))
        .collect::<Vec<_>>();
    let losing_players = game
        .players
        .iter()
        .filter(|player| !player.won)
        .map(|player| GameCardPlayer::new(player.username.clone(), player.elo_change))
        .collect::<Vec<_>>();
    let recorded_by = game.recorded_by.clone();
    let header_id = short_id(&game.id);
    let edit_route = Route::ModerationGame {
        game_id: game.id.clone(),
    };

    let delete = move |_| {
        let game_id = game_id.clone();
        loading.set(true);
        feedback.set(None);
        spawn(async move {
            match moderation::moderation_delete_game(game_id).await {
                Ok(()) => {
                    feedback.set(Some(FeedbackMessage::success(
                        "Partie supprimée et effets annulés.",
                    )));
                    refresh += 1;
                }
                Err(error) => {
                    redirect_if_login_required(nav, &error);
                    feedback.set(Some(error.into()));
                }
            }
            loading.set(false);
        });
    };

    let actions = rsx! {
        Link {
            class: "important-button",
            to: edit_route,
            "Modifier"
        }
        ConfirmAction {
            armed: confirm_delete,
            label: "Supprimer".to_string(),
            confirm_label: "Confirmer".to_string(),
            class: "important-button warning-button".to_string(),
            confirm_class: "important-button danger-button".to_string(),
            disabled: loading(),
            on_confirm: delete,
        }
    };
    let footer = feedback().map(|message| {
        rsx! {
            Feedback { message: Some(message) }
        }
    });

    rsx! {
        GameCard {
            won_score: game.won_score.max(0) as u64,
            lost_score: game.lost_score.max(0) as u64,
            played_at: game.played_at,
            winning_players,
            losing_players,
            recorded_by: Some(recorded_by),
            header_id: Some(header_id),
            actions: Some(actions),
            footer,
            variant: GameCardVariant::Moderation,
        }
    }
}

/// Liste globale des parties.
#[component]
pub fn ModerationGames() -> Element {
    rsx! { GamesDashboard {} }
}

#[component]
fn GamesDashboard() -> Element {
    let mut current_page = use_signal(|| 0u64);
    let mut refresh = use_signal(|| 0u64);
    let on_search_change = use_callback(move |_: String| current_page.set(0));
    let mut search = use_debounced_search(on_search_change);
    let search_query = search.query();

    rsx! {
        div { class: "moderation-container route-container",
            Link { class: "back-link", to: Route::Moderation {}, "← Retour à la modération" }
            PageHeader {
                title: "Parties".to_string(),
                subtitle: Some(
                    "Recherchez une partie par joueur ou identifiant, puis corrigez-la."
                        .to_string(),
                ),
                actions: Some(rsx! {
                    RefreshButton { onclick: move |_| refresh += 1 }
                }),
            }

            SearchInput {
                class: "moderation-search".to_string(),
                value: search.value(),
                placeholder: "Rechercher un joueur ou une partie...".to_string(),
                aria_label: "Rechercher une partie".to_string(),
                on_input: move |value| search.set_input(value),
                on_clear: move |_| search.clear(),
            }

            GameList {
                search_query,
                current_page,
                refresh,
                on_page_change: move |value| current_page.set(value),
            }
        }
    }
}

#[component]
fn GameList(
    search_query: ReadSignal<String>,
    current_page: ReadSignal<u64>,
    refresh: Signal<u64>,
    on_page_change: EventHandler<u64>,
) -> Element {
    let nav = use_navigator();
    let games_resource = use_resource(move || {
        let _ = refresh();
        let query = search_query();
        let page = current_page();
        async move { moderation::moderation_list_games(query, page).await }
    });
    use_effect(move || {
        if let Some(Err(error)) = games_resource() {
            redirect_if_login_required(nav, &error);
        }
    });

    match games_resource() {
        Some(Ok(game_page)) => rsx! {
            p { class: "moderation-count", "{game_page.total} partie(s)" }
            div { class: "moderation-game-list",
                for game in game_page.items.iter() {
                    GameAdminCard { key: "{game.id}", game: game.clone(), refresh }
                }
            }
            if game_page.items.is_empty() {
                Feedback { message: Some(FeedbackMessage::info("Aucune partie trouvée")) }
            }
            if game_page.total > MODERATION_GAME_PAGE_SIZE {
                PageSwitcher {
                    current_page: current_page(),
                    total: game_page.total,
                    page_size: MODERATION_GAME_PAGE_SIZE,
                    current_page_change: move |value| on_page_change.call(value),
                }
            }
        },
        Some(Err(error)) => rsx! {
            Feedback { message: Some(error.into()) }
        },
        None => rsx! {
            Feedback { message: Some(FeedbackMessage::loading("Chargement...")) }
        },
    }
}
