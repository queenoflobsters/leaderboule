//! Saisie d'une équipe : titre, score et sélection des joueurs.
//!
//! Composant partagé entre la saisie d'une nouvelle partie et l'édition d'une
//! partie en modération.

use dioxus::{core::Task, prelude::*};

use crate::{
    api::db::global::{self, UserSearchItem},
    client::{
        components::{
            feedback::{Feedback, FeedbackMessage},
            icons::{IconClose, IconMinus, IconPlus},
        },
        route::Route,
    },
};

/// Score maximal d'une partie de pétanque.
const MAX_SCORE: u64 = 13;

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

#[component]
fn PlayerSelector(
    members: Signal<Vec<UserSearchItem>>,
    #[props(default)] other_members: Option<Signal<Vec<UserSearchItem>>>,
) -> Element {
    let mut search_input = use_signal(String::new);
    let mut search_query = use_signal(String::new);
    let mut debounce_task = use_signal(|| None::<Task>);
    let mut error = use_signal(|| Option::<String>::None);

    let on_input = move |evt: Event<FormData>| {
        let value = evt.value();
        search_input.set(value.clone());
        error.set(None);
        if let Some(task) = debounce_task.take() {
            task.cancel();
        }
        let task = spawn(async move {
            #[cfg(target_arch = "wasm32")]
            gloo_timers::future::TimeoutFuture::new(300).await;
            search_query.set(value);
        });
        debounce_task.set(Some(task));
    };

    let on_clear = move |_| {
        reset_search(search_input, search_query, debounce_task, error);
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
        members.write().push(item);
        reset_search(search_input, search_query, debounce_task, error);
    };

    rsx! {
        div { class: "player-selector-container",
            div { class: "player-selector-banner",
                input {
                    class: "player-selector-search-bar",
                    r#type: "search",
                    placeholder: "Rechercher...",
                    aria_label: "Rechercher un joueur",
                    value: "{search_input}",
                    oninput: on_input,
                }
                button {
                    class: "player-selector-clear",
                    r#type: "button",
                    aria_label: "Effacer la recherche",
                    onclick: on_clear,
                    IconClose {}
                }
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

/// Réinitialise le champ de recherche, la requête débouncée et le message d'erreur.
fn reset_search(
    mut search_input: Signal<String>,
    mut search_query: Signal<String>,
    mut debounce_task: Signal<Option<Task>>,
    mut error: Signal<Option<String>>,
) {
    if let Some(task) = debounce_task.take() {
        task.cancel();
    }
    search_input.set(String::new());
    search_query.set(String::new());
    error.set(None);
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
