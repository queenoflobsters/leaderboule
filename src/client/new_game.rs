use crate::{
    api::{
        db::{self, global::GameSendItem},
        validation::verify_game,
    },
    client::{
        components::{
            feedback::{Feedback, FeedbackMessage},
            team_entry::TeamEntry,
        },
        route::Route,
    },
};
use dioxus::prelude::*;

#[component]
pub fn NewGame() -> Element {
    let nav = use_navigator();

    let left_score = use_signal(|| 13_u64);
    let right_score = use_signal(|| 0_u64);
    let (left_title, right_title) = if left_score() >= right_score() {
        ("Équipe gagnante", "Équipe perdante")
    } else {
        ("Équipe perdante", "Équipe gagnante")
    };
    let left_team_members = use_signal(Vec::new);
    let right_team_members = use_signal(Vec::new);
    let mut error_msg = use_signal(|| Option::<FeedbackMessage>::None);
    let mut submit_loading = use_signal(|| false);

    let submit_game = move |_| {
        if *submit_loading.peek() {
            return;
        }
        error_msg.set(None);
        let game = {
            let left_members = left_team_members.read();
            let right_members = right_team_members.read();
            GameSendItem::construct(left_score(), right_score(), &left_members, &right_members)
        };
        if let Err(error) = verify_game(&game) {
            error_msg.set(Some(error.into()));
            return;
        }
        submit_loading.set(true);
        spawn(async move {
            match db::global::register_game(game).await {
                Ok(()) => {
                    submit_loading.set(false);
                    nav.push(Route::History);
                }
                Err(error) if error.requires_login() => {
                    submit_loading.set(false);
                    nav.replace(Route::Login);
                }
                Err(error) => {
                    error_msg.set(Some(error.into()));
                    submit_loading.set(false);
                }
            }
        });
    };

    rsx! {
        div { class: "new-game-container route-container",
            div { class: "team-entry-container",
                TeamEntry {
                    title: left_title,
                    score: left_score,
                    members: left_team_members,
                    other_members: Some(right_team_members),
                }
                TeamEntry {
                    title: right_title,
                    score: right_score,
                    members: right_team_members,
                    other_members: Some(left_team_members),
                }
            }
            Feedback { message: error_msg() }
            button {
                class: "validate-button",
                disabled: submit_loading(),
                onclick: submit_game,
                {if submit_loading() { "Chargement..." } else { "Valider" }}
            }
        }
    }
}
