//! Saisie d'une équipe : titre, score et sélection des joueurs.
//!
//! Composant partagé entre la saisie d'une nouvelle partie et l'édition d'une
//! partie en modération.

use dioxus::prelude::*;

use crate::{
    api::{
        db::global::{self, UserSearchItem},
        validation::{MAX_GAME_SCORE, MAX_TEAM_SIZE},
    },
    client::{
        components::{
            feedback::{Feedback, FeedbackMessage},
            icons::{IconClose, IconMinus, IconPlus},
            search_input::SearchInput,
        },
        hooks::use_debounced_search,
        route::Route,
    },
};

/// Score maximal d'une partie de pétanque.
const MAX_SCORE: u64 = MAX_GAME_SCORE;

/// Saisie complète d'une équipe (titre, score, joueurs).
///
/// Le composant ne crée pas ses propres signaux : l'appelant garde la main sur
/// l'état (`score` et `members`) pour pouvoir le valider et l'envoyer au serveur.
#[component]
pub fn TeamEntry(
    title: String,
    score: Signal<u64>,
    members: Signal<Vec<UserSearchItem>>,
    /// Membres de l'équipe adverse, pour empêcher d'ajouter deux fois le même
    /// joueur sur le terrain. Optionnel : sans lui, seule cette équipe est filtrée.
    #[props(default)]
    other_members: Option<Signal<Vec<UserSearchItem>>>,
) -> Element {
    rsx! {
        section { class: "team-entry",
            h2 { class: "team-entry-title", "{title}" }
            ScoreInput { score }
            PlayerSelector { members, other_members }
        }
    }
}

#[component]
fn ScoreInput(score: Signal<u64>) -> Element {
    let mut score = score;
    let decrease_score = move |_| score.set(score().saturating_sub(1));
    let increase_score = move |_| score.set((score() + 1).min(MAX_SCORE));

    rsx! {
        div { class: "score-input",
            button {
                class: "score-input-button",
                r#type: "button",
                aria_label: "Diminuer le score",
                onclick: decrease_score,
                IconMinus {}
            }
            input {
                class: "score-input-field",
                r#type: "text",
                inputmode: "numeric",
                pattern: "[0-9]*",
                placeholder: "0",
                aria_label: "Score de l'équipe",
                value: "{score}",
                oninput: move |evt| {
                    let parsed = evt
                        .value()
                        .chars()
                        .filter(|c| c.is_ascii_digit())
                        .collect::<String>()
                        .parse::<u64>()
                        .unwrap_or(0);
                    score.set(parsed.min(MAX_SCORE));
                },
            }
            button {
                class: "score-input-button",
                r#type: "button",
                aria_label: "Augmenter le score",
                onclick: increase_score,
                IconPlus {}
            }
        }
    }
}

fn can_add_team_member(current_count: usize) -> bool {
    current_count < MAX_TEAM_SIZE
}

#[component]
fn PlayerSelector(
    members: Signal<Vec<UserSearchItem>>,
    #[props(default)] other_members: Option<Signal<Vec<UserSearchItem>>>,
) -> Element {
    let on_search_change = use_callback(|_: String| {});
    let mut search = use_debounced_search(on_search_change);
    let search_query = search.query();
    let mut error = use_signal(|| Option::<String>::None);

    let on_clear = move |_| {
        search.clear();
        error.set(None);
    };

    let on_pick = move |item: UserSearchItem| {
        let duplicate = members
            .read()
            .iter()
            .any(|member| member.username == item.username)
            || other_members.is_some_and(|other| {
                other
                    .read()
                    .iter()
                    .any(|member| member.username == item.username)
            });
        if duplicate {
            error.set(Some(format!(
                "{} ne peut pas apparaître deux fois dans une partie",
                item.username
            )));
            return;
        }
        if !can_add_team_member(members.read().len()) {
            error.set(Some(
                "La taille maximum d'une équipe est de six personnes".to_string(),
            ));
            return;
        }
        members.write().push(item);
        search.clear();
        error.set(None);
    };

    rsx! {
        div { class: "player-selector-container",
            SearchInput {
                value: search.value(),
                placeholder: "Rechercher...".to_string(),
                aria_label: "Rechercher un joueur".to_string(),
                on_input: move |value| {
                    search.set_input(value);
                    error.set(None);
                },
                on_clear,
            }

            if let Some(message) = error() {
                Feedback { message: Some(FeedbackMessage::error(message)) }
            }

            if !search_query().trim().is_empty() {
                div { class: "player-selector-search-box",
                    SuspenseBoundary {
                        fallback: |_| rsx! {
                            Feedback { message: Some(FeedbackMessage::loading("Patience...")) }
                        },
                        PlayerSearchBox {
                            search_query,
                            on_pick,
                        }
                    }
                }
            }

            div { class: "selected-players-box",
                SelectedPlayersBox { members }
            }
        }
    }
}

#[component]
fn PlayerSearchBox(
    search_query: ReadSignal<String>,
    on_pick: EventHandler<UserSearchItem>,
) -> Element {
    let nav = use_navigator();
    let results_resource = use_server_future(move || {
        let query = search_query();
        async move { global::search_user(query).await }
    })?;
    use_effect(move || {
        if let Some(Err(error)) = results_resource() {
            if error.requires_login() {
                nav.replace(Route::Login);
            }
        }
    });

    match results_resource() {
        Some(Ok(players)) if players.is_empty() => rsx! {
            Feedback { message: Some(FeedbackMessage::info("Aucun joueur trouvé")) }
        },
        Some(Ok(players)) => rsx! {
            for item in players {
                UserSearchResult {
                    key: "{item.username}",
                    item: item.clone(),
                    on_pick,
                }
            }
        },
        Some(Err(error)) => rsx! {
            Feedback { message: Some(error.into()) }
        },
        None => rsx! {
            Feedback { message: Some(FeedbackMessage::loading("Patience...")) }
        },
    }
}

#[component]
fn UserSearchResult(item: UserSearchItem, on_pick: EventHandler<UserSearchItem>) -> Element {
    rsx! {
        button {
            class: "user-search-card",
            r#type: "button",
            onclick: move |_| on_pick.call(item.clone()),
            span { class: "user-search-card-username", "{item.username}" }
            span { class: "user-search-card-elo cool-glow", "{item.elo}" }
        }
    }
}

#[component]
fn UserSearchCard(item: UserSearchItem) -> Element {
    rsx! {
        div { class: "user-search-card",
            span { class: "user-search-card-username", "{item.username}" }
            span { class: "user-search-card-elo cool-glow", "{item.elo}" }
        }
    }
}

#[component]
fn SelectedPlayersBox(members: Signal<Vec<UserSearchItem>>) -> Element {
    let current = members();
    if current.is_empty() {
        return rsx! {
            Feedback { message: Some(FeedbackMessage::info("Équipe vide")) }
        };
    }

    rsx! {
        for item in current {
            {
                let username = item.username.clone();
                rsx! {
                    div { class: "selected-player", key: "{username}",
                        UserSearchCard { item: item.clone() }
                        button {
                            class: "selected-player-remove-button",
                            r#type: "button",
                            aria_label: "Retirer {username}",
                            onclick: {
                                let username = username.clone();
                                move |_| {
                                    members
                                        .write()
                                        .retain(|member| member.username != username);
                                }
                            },
                            IconClose {}
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{can_add_team_member, MAX_TEAM_SIZE};

    #[test]
    fn team_size_guard_allows_up_to_max_team_size() {
        assert!(can_add_team_member(0));
        assert!(can_add_team_member(MAX_TEAM_SIZE - 1));
        assert!(!can_add_team_member(MAX_TEAM_SIZE));
        assert!(!can_add_team_member(MAX_TEAM_SIZE + 1));
    }
}
