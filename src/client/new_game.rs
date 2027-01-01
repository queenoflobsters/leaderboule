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
        ("Équipe Gagnante", "Équipe Perdante")
    } else {
        ("Équipe Perdante", "Équipe Gagnante")
    };
    let left_team_members = use_signal(Vec::new);
    let right_team_members = use_signal(Vec::new);
    let mut error_msg = use_signal(|| Option::<FeedbackMessage>::None);
    let mut submit_button_msg = use_signal(|| "Valider".to_string());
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
        submit_button_msg.set("Chargement...".to_string());
        spawn(async move {
            match db::global::register_game(game).await {
                Ok(()) => {
                    submit_button_msg.set("Partie enregistrée !".to_string());
                    nav.push(Route::History);
                }
                Err(error) if error.requires_login() => {
                    submit_button_msg.set("Valider".to_string());
                    nav.replace(Route::Login);
                }
                Err(error) => {
                    submit_button_msg.set("Valider".to_string());
                    error_msg.set(Some(error.into()));
                }
            }
            submit_loading.set(false)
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
                {submit_button_msg()}
            }
        }
    }
}
