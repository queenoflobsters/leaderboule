use dioxus::prelude::*;

use crate::{
    api::{
        db::global::{self, GameSendItem},
        moderation::{self, GameEditInput, ModerationGamePlayer, ModerationGameSummary},
        utils,
        validation::validate_edited_game,
    },
    client::{
        components::{
            confirm_action::ConfirmAction,
            feedback::{Feedback, FeedbackMessage},
            page_header::PageHeader,
            team_entry::TeamEntry,
        },
        page_not_found::PageNotFound,
        route::Route,
    },
};

use super::{redirect_if_login_required, short_id};

/// Éditeur d'une partie.
#[component]
pub fn ModerationGamePage(game_id: String) -> Element {
    rsx! { GameEditor { key: "{game_id}", game_id } }
}

#[component]
fn GameEditor(game_id: String) -> Element {
    let expected_game_id = game_id.clone();
    let nav = use_navigator();
    let game_resource = use_resource(use_reactive!(|game_id| {
        let id = game_id.clone();
        async move { moderation::moderation_get_game(id).await }
    }));
    use_effect(move || {
        if let Some(Err(error)) = game_resource() {
            redirect_if_login_required(nav, &error);
        }
    });

    match game_resource() {
        Some(Ok(game)) if game.id.eq_ignore_ascii_case(&expected_game_id) => rsx! {
            GameEditorForm { key: "{game.id}", game }
        },
        Some(Ok(_)) => rsx! {
            Feedback { message: Some(FeedbackMessage::loading("Chargement de la partie...")) }
        },
        Some(Err(error)) if error.is_forbidden() => rsx! {
            PageNotFound { segments: vec![], animated: false }
        },
        Some(Err(error)) => rsx! {
            div { class: "moderation-container route-container",
                Link { class: "back-link", to: Route::ModerationGames {}, "← Retour aux parties" }
                Feedback { message: Some(error.into()) }
            }
        },
        None => rsx! {
            Feedback { message: Some(FeedbackMessage::loading("Chargement de la partie...")) }
        },
    }
}

#[component]
fn GameEditorForm(game: ModerationGameSummary) -> Element {
    let nav = use_navigator();
    let to_team_member = |player: &ModerationGamePlayer| global::UserSearchItem {
        username: player.username.clone(),
        elo: player.elo.max(0) as u64,
    };
    let winning_initial: Vec<global::UserSearchItem> = game
        .players
        .iter()
        .filter(|player| player.won)
        .map(to_team_member)
        .collect();
    let losing_initial: Vec<global::UserSearchItem> = game
        .players
        .iter()
        .filter(|player| !player.won)
        .map(to_team_member)
        .collect();

    let won_score = use_signal(|| game.won_score.max(0) as u64);
    let lost_score = use_signal(|| game.lost_score.max(0) as u64);
    let winning_team = use_signal(|| winning_initial);
    let losing_team = use_signal(|| losing_initial);
    let mut loading = use_signal(|| false);
    let confirm_delete = use_signal(|| false);
    let mut feedback = use_signal(|| Option::<FeedbackMessage>::None);
    let game_id = game.id.clone();

    let save = {
        let game_id = game_id.clone();
        move |_| {
            if *loading.peek() {
                return;
            }
            let won = won_score();
            let lost = lost_score();
            let winning: Vec<String> = winning_team()
                .into_iter()
                .map(|member| member.username)
                .collect();
            let losing: Vec<String> = losing_team()
                .into_iter()
                .map(|member| member.username)
                .collect();
            let candidate = GameSendItem {
                left_score: won,
                right_score: lost,
                left_team: winning,
                right_team: losing,
            };
            if let Err(error) = validate_edited_game(&candidate) {
                feedback.set(Some(error.into()));
                return;
            }

            let input = GameEditInput {
                game_id: game_id.clone(),
                won_score: won,
                lost_score: lost,
                winning_team: candidate.left_team,
                losing_team: candidate.right_team,
            };
            loading.set(true);
            feedback.set(None);
            spawn(async move {
                match moderation::moderation_update_game(input).await {
                    Ok(()) => {
                        nav.push(Route::ModerationGames);
                    }
                    Err(error) => {
                        redirect_if_login_required(nav, &error);
                        feedback.set(Some(error.into()));
                    }
                }
                loading.set(false);
            });
        }
    };

    let delete = {
        let game_id = game_id.clone();
        move |_| {
            if *loading.peek() {
                return;
            }
            let game_id = game_id.clone();
            loading.set(true);
            feedback.set(None);
            spawn(async move {
                match moderation::moderation_delete_game(game_id).await {
                    Ok(()) => {
                        nav.push(Route::ModerationGames);
                    }
                    Err(error) => {
                        redirect_if_login_required(nav, &error);
                        feedback.set(Some(error.into()));
                    }
                }
                loading.set(false);
            });
        }
    };

    rsx! {
        div { class: "moderation-container route-container",
            Link { class: "back-link", to: Route::ModerationGames {}, "← Retour aux parties" }
            PageHeader {
                title: "Éditer la partie".to_string(),
                subtitle: Some(format!(
                    "Partie #{} · enregistrée le {}",
                    short_id(&game.id),
                    utils::format_date_and_hour(game.played_at)
                )),
            }

            div { class: "moderation-warning",
                "Modifier cette partie annule d'abord son ancien Elo pour tous les joueurs, puis applique le nouveau calcul. Les statistiques de victoires et de défaites sont recalculées."
            }

            div { class: "team-entry-container",
                TeamEntry {
                    title: "Équipe gagnante".to_string(),
                    score: won_score,
                    members: winning_team,
                    other_members: Some(losing_team),
                }
                TeamEntry {
                    title: "Équipe perdante".to_string(),
                    score: lost_score,
                    members: losing_team,
                    other_members: Some(winning_team),
                }
            }

            Feedback { message: feedback() }

            div { class: "moderation-button-row",
                button {
                    class: "important-button",
                    r#type: "button",
                    disabled: loading(),
                    onclick: save,
                    "Enregistrer la partie"
                }
                ConfirmAction {
                    armed: confirm_delete,
                    label: "Supprimer la partie".to_string(),
                    confirm_label: "Confirmer la suppression".to_string(),
                    class: "important-button warning-button".to_string(),
                    confirm_class: "important-button danger-button".to_string(),
                    disabled: loading(),
                    on_confirm: delete,
                }
            }
        }
    }
}
