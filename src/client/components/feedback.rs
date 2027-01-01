//! Message de retour unique (erreur, succès, information, chargement).

use dioxus::prelude::*;

use crate::api::error::AppError;

/// Contenu d'un message de retour, avec son rôle d'accessibilité implicite.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedbackMessage {
    Info(String),
    Loading(String),
    Success(String),
    Error(String),
}

impl FeedbackMessage {
    pub fn info(message: impl Into<String>) -> Self {
        Self::Info(message.into())
    }

    pub fn loading(message: impl Into<String>) -> Self {
        Self::Loading(message.into())
    }

    pub fn success(message: impl Into<String>) -> Self {
        Self::Success(message.into())
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self::Error(message.into())
    }
}

impl From<AppError> for FeedbackMessage {
    fn from(error: AppError) -> Self {
        Self::Error(error.to_string())
    }
}

#[component]
pub fn Feedback(
    #[props(default)] message: Option<FeedbackMessage>,
    #[props(default)] class: String,
) -> Element {
    let Some(message) = message else {
        return rsx! {};
    };

    match message {
        FeedbackMessage::Error(text) => rsx! {
            p { class: "feedback feedback-error {class}", role: "alert", "{text}" }
        },
        FeedbackMessage::Success(text) => rsx! {
            p { class: "feedback feedback-success {class}", role: "status", "{text}" }
        },
        FeedbackMessage::Info(text) => rsx! {
            p { class: "feedback feedback-info {class}", role: "status", "{text}" }
        },
        FeedbackMessage::Loading(text) => rsx! {
            p {
                class: "feedback feedback-loading {class}",
                role: "status",
                aria_busy: "true",
                "{text}"
            }
        },
    }
}
