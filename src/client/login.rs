use crate::api::{
    auth::{self, LoginOutcome},
    validation::normalize_email,
};
use crate::client::{
    components::feedback::{Feedback, FeedbackMessage},
    route::Route,
};
use dioxus::prelude::*;

#[component]
pub fn Login() -> Element {
    let mut email = use_signal(String::new);
    let mut password = use_signal(String::new);
    let mut error_msg = use_signal(|| Option::<FeedbackMessage>::None);
    let mut is_loading = use_signal(|| false);
    let mut show_forgot_popup = use_signal(|| false);
    let mut requiring_change = use_signal(|| false);
    let mut rotation_email = use_signal(String::new);
    let mut rotation_temporary_password = use_signal(String::new);
    let mut new_password = use_signal(String::new);
    let mut confirm_password = use_signal(String::new);
    let nav = navigator();

    let on_submit = move |evt: FormEvent| {
        evt.prevent_default();
        if *is_loading.peek() {
            return;
        }
        is_loading.set(true);
        // Miroir UX de la normalisation serveur (D6) ; le serveur reste autoritaire.
        let user_email = normalize_email(&email());
        let user_password = password();
        let submitted_email = user_email.clone();

        spawn(async move {
            error_msg.set(None);

            match auth::login(user_email, user_password.clone()).await {
                Ok(LoginOutcome::Success) => {
                    is_loading.set(false);
                    nav.push(Route::Leaderboard);
                }
                Ok(LoginOutcome::PasswordChangeRequired) => {
                    rotation_email.set(submitted_email);
                    rotation_temporary_password.set(user_password);
                    password.set(String::new());
                    new_password.set(String::new());
                    confirm_password.set(String::new());
                    error_msg.set(None);
                    requiring_change.set(true);
                    is_loading.set(false);
                }
                Err(error) => {
                    error_msg.set(Some(error.into()));
                    is_loading.set(false);
                }
            }
        });
    };

    let on_complete_password_change = move |evt: FormEvent| {
        evt.prevent_default();
        if *is_loading.peek() {
            return;
        }
        let user_email = rotation_email();
        let temporary_password = rotation_temporary_password();
        let chosen_password = new_password();
        let confirmation = confirm_password();

        if chosen_password != confirmation {
            error_msg.set(Some(FeedbackMessage::error(
                "Les deux mots de passe ne correspondent pas.",
            )));
            return;
        }
        is_loading.set(true);

        spawn(async move {
            error_msg.set(None);

            match auth::complete_password_change(user_email, temporary_password, chosen_password)
                .await
            {
                Ok(()) => {
                    rotation_temporary_password.set(String::new());
                    new_password.set(String::new());
                    confirm_password.set(String::new());
                    is_loading.set(false);
                    nav.push(Route::Leaderboard);
                }
                Err(error) => {
                    error_msg.set(Some(error.into()));
                    is_loading.set(false);
                }
            }
        });
    };

    let cancel_password_change = move |_| {
        if *is_loading.peek() {
            return;
        }
        rotation_temporary_password.set(String::new());
        rotation_email.set(String::new());
        new_password.set(String::new());
        confirm_password.set(String::new());
        error_msg.set(None);
        requiring_change.set(false);
    };

    rsx! {
        div { class: "login-outer-container route-container",
            h1 { class: "login-title", "Petanqu'INSA" }
            div { class: "login-inner-container",
                if requiring_change() {
                    p { class: "login-rotation-title", "Changement de mot de passe requis" }
                    p { class: "login-rotation-hint",
                        "Votre compte utilise un mot de passe temporaire. Choisissez un nouveau mot de passe définitif pour continuer."
                    }
                    p { class: "login-rotation-account", "Compte : {rotation_email()}" }
                    form {
                        class: "login-form",
                        onsubmit: on_complete_password_change,
                        label { class: "login-field", r#for: "login-new-password",
                            span { "Nouveau mot de passe" }
                            input {
                                id: "login-new-password",
                                class: "login-input",
                                r#type: "password",
                                placeholder: "Nouveau mot de passe",
                                autocomplete: "new-password",
                                value: "{new_password}",
                                oninput: move |e| {
                                    error_msg.set(None);
                                    new_password.set(e.value());
                                },
                                required: true,
                            }
                        }
                        label { class: "login-field", r#for: "login-confirm-password",
                            span { "Confirmer le nouveau mot de passe" }
                            input {
                                id: "login-confirm-password",
                                class: "login-input",
                                r#type: "password",
                                placeholder: "Confirmer le nouveau mot de passe",
                                autocomplete: "new-password",
                                value: "{confirm_password}",
                                oninput: move |e| {
                                    error_msg.set(None);
                                    confirm_password.set(e.value());
                                },
                                required: true,
                            }
                        }
                        button { class: "login-button",
                            type: "submit",
                            disabled: is_loading(),
                            {if is_loading() { "Enregistrement..." } else { "Définir le mot de passe" }}
                        }
                    }

                    Feedback { message: error_msg() }

                    button { class: "forgot-password-button",
                        r#type: "button",
                        disabled: is_loading(),
                        onclick: cancel_password_change,
                        "Retour à la connexion"
                    }
                } else {
                    p { "C'est votre première connexion :" }
                    div { class: "instruction-container",
                        span { class: "instruction-bullet", "1" }
                        a { href: "https://www.helloasso.com/associations/petanqu-insa-club", "Adhérez à Petanqu'INSA via Helloasso"}
                        span { class: "instruction-bullet", "2" }
                        span { "Entrez l'adresse e-mail utilisée pour votre adhésion"}
                        span { class: "instruction-bullet", "3" }
                        span { "Choisissez un mot de passe" }

                    }
                    p { "Entrez votre adresse e-mail d'adhésion :" }
                    form {
                        class: "login-form",
                        onsubmit: on_submit,
                        label { class: "login-field", r#for: "login-email",
                            span { "Adresse e-mail" }
                            input {
                                id: "login-email",
                                class: "login-input",
                                r#type: "email",
                                placeholder: "petanque@petanque.fr",
                                autocomplete: "email",
                                value: "{email}",
                                oninput: move |e| email.set(e.value()),
                                required: true,
                            }
                        }
                        label { class: "login-field", r#for: "login-password",
                            span { "Mot de passe" }
                            input {
                                id: "login-password",
                                class: "login-input",
                                r#type: "password",
                                placeholder: "Mot de passe",
                                autocomplete: "current-password",
                                value: "{password}",
                                oninput: move |e| password.set(e.value()),
                                required: true,
                            }
                        }
                        button { class: "login-button",
                            type: "submit",
                            disabled: is_loading(),
                            {if is_loading() { "Vérification..." } else { "Se connecter" }}
                        }
                    }

                    Feedback { message: error_msg() }

                    button { class: "forgot-password-button",
                        r#type: "button",
                        onclick: move |_| show_forgot_popup.toggle(),
                        "J'ai oublié mon mot de passe"
                    }

                    if show_forgot_popup() {
                        div { class: "forgotten-password",
                            span { "Si vous avez oublié ou perdu votre mot de passe, envoyez un e-mail à " }
                            span { class: "petanque-email", "petanquinsaclub@asso-insa-lyon.fr"}
                            span { " depuis l'adresse e-mail de votre adhésion Helloasso avec pour objet « Mot de passe oublié » : nous nous occuperons de tout !"}
                        }
                    }
                }
            }
        }
    }
}
