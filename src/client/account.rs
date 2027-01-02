use std::{cell::RefCell, rc::Rc};

use dioxus::{core::Task, prelude::*};

use crate::{
    api::{auth, db::current_user},
    client::{
        access::AccessContext,
        components::{
            feedback::{Feedback, FeedbackMessage},
            icons::{IconMonitor, IconMoon, IconSun},
            profile::{AccountTitle, ProfileStats},
        },
        route::Route,
        theme::{self, ThemeMode},
    },
};

#[component]
pub fn Account() -> Element {
    rsx! {
        SuspenseBoundary {
            fallback: |_| rsx! {
                div { class: "account-container route-container",
                    Feedback { message: Some(FeedbackMessage::loading("Chargement...")) }
                }
            },
            AccountContent {}
        }
    }
}

/// Contenu du compte : le chargement initial est suspendu dans la frontière
/// locale, puis les rafraîchissements mettent à jour le profil sans suspendre
/// ni effacer l'affichage courant.
#[component]
fn AccountContent() -> Element {
    let nav = use_navigator();
    let access = use_context::<AccessContext>();
    let initial_profile = use_server_future(current_user::get_profile)?;
    let initial_value = initial_profile();
    let profile = use_signal(move || initial_value);
    let error_msg = use_signal(String::new);
    let mut refresh = use_signal(|| 0u64);
    let mut retrying = use_signal(|| false);
    let refresh_task = use_hook(|| Rc::new(RefCell::new(Option::<Task>::None)));

    use_effect(move || {
        if matches!(profile(), Some(Err(error)) if error.requires_login()) {
            nav.replace(Route::Login);
        }
    });

    use_effect(move || {
        let request = (refresh)();
        if request == 0 {
            return;
        }
        if let Some(task) = refresh_task.borrow_mut().take() {
            task.cancel();
        }
        let mut profile = profile;
        let mut error_msg = error_msg;
        let mut retrying = retrying;
        retrying.set(true);
        let task = spawn(async move {
            match current_user::get_profile().await {
                Ok(data) => {
                    error_msg.set(String::new());
                    profile.set(Some(Ok(data)));
                }
                Err(error) if error.requires_login() => {
                    profile.set(Some(Err(error)));
                }
                Err(error) => {
                    if matches!(profile(), Some(Ok(_))) {
                        error_msg.set(error.to_string());
                    } else {
                        profile.set(Some(Err(error)));
                    }
                }
            }
            retrying.set(false);
        });
        *refresh_task.borrow_mut() = Some(task);
    });

    match profile() {
        Some(Ok(profile)) => {
            let email = profile.email.clone();
            rsx! {
                div { class: "account-container route-container",
                    AccountTitle { username: &profile.username, member_since: profile.member_since }
                    ProfileStats {
                        elo: profile.elo,
                        best_elo: profile.best_elo,
                        games_played: profile.games_played,
                        games_won: profile.games_won,
                        games_lost: profile.games_lost,
                        win_ratio: profile.win_ratio,
                        rank: profile.rank,
                    }
                    ThemeSwitcher {}
                    GameHistoryVisibilityToggle {
                        key: "{profile.show_game_history}",
                        initial_visible: profile.show_game_history,
                    }

                    if !error_msg().is_empty() {
                        Feedback { message: Some(FeedbackMessage::error(error_msg())) }
                    }
                    if let Some(error) = access.refresh_error() {
                        Feedback { message: Some(error.into()) }
                    }

                    Management { error_msg, email, refresh }
                }
            }
        }
        Some(Err(error)) => {
            let requires_login = error.requires_login();
            let message = if requires_login {
                FeedbackMessage::loading("Redirection vers la connexion...")
            } else {
                FeedbackMessage::error(error.to_string())
            };
            rsx! {
                div { class: "account-container route-container",
                    h1 { class: "username-title", "Mon compte" }
                    Feedback { message: Some(message) }
                    if !error_msg().is_empty() {
                        Feedback { message: Some(FeedbackMessage::error(error_msg())) }
                    }
                    if !requires_login {
                        if error.is_retryable() {
                            button {
                                class: "important-button",
                                r#type: "button",
                                disabled: retrying(),
                                onclick: move |_| {
                                    if retrying() {
                                        return;
                                    }
                                    retrying.set(true);
                                    refresh += 1;
                                },
                                if retrying() { "Chargement..." } else { "Réessayer" }
                            }
                        }
                        div { class: "profile-container management-container",
                            DisconnectButton { error_msg }
                        }
                        ThemeSwitcher {}
                    }
                }
            }
        }
        None => rsx! {
            div { class: "account-container route-container",
                Feedback { message: Some(FeedbackMessage::loading("Chargement...")) }
            }
        },
    }
}

#[component]
fn ThemeSwitcher() -> Element {
    let theme = use_context::<Signal<ThemeMode>>();
    let current = theme();

    rsx! {
        section { class: "profile-container theme-settings-container", aria_labelledby: "theme-settings-title",
            div { class: "theme-settings-header",
                h2 { class: "theme-settings-title", id: "theme-settings-title", "Apparence" }
                p { class: "theme-settings-description",
                    "Clair, sombre ou automatique selon les réglages de votre appareil."
                }
            }
            div { class: "theme-switch", role: "group", aria_label: "Thème de l'interface",
                for mode in ThemeMode::ALL {
                    button {
                        key: "{mode.as_str()}",
                        r#type: "button",
                        class: if current == mode { "theme-switch-option active" } else { "theme-switch-option" },
                        aria_pressed: current == mode,
                        onclick: move |_| theme::set_theme(theme, mode),
                        {match mode {
                            ThemeMode::Light => rsx! { IconSun { class: "theme-switch-icon".to_string() } },
                            ThemeMode::Dark => rsx! { IconMoon { class: "theme-switch-icon".to_string() } },
                            ThemeMode::System => rsx! { IconMonitor { class: "theme-switch-icon".to_string() } },
                        }}
                        span { "{mode.label()}" }
                    }
                }
            }
        }
    }
}

#[component]
fn GameHistoryVisibilityToggle(initial_visible: bool) -> Element {
    let nav = use_navigator();
    let mut visible = use_signal(|| initial_visible);
    let mut loading = use_signal(|| false);
    let mut toggle_error = use_signal(|| Option::<String>::None);
    let mut toggle_success = use_signal(|| Option::<String>::None);

    rsx! {
        section { class: "profile-container theme-settings-container", aria_labelledby: "game-history-visibility-title",
            div { class: "theme-settings-header",
                h2 { class: "theme-settings-title", id: "game-history-visibility-title",
                    "Visibilité de l'historique"
                }
                p { class: "theme-settings-description",
                    "Choisissez si les autres joueurs peuvent voir les parties que vous avez jouées. Vos statistiques restent visibles."
                }
            }
            if loading() {
                span { class: "sr-only", role: "status", aria_live: "polite", "Enregistrement..." }
            }
            button {
                class: "important-button",
                r#type: "button",
                role: "switch",
                aria_labelledby: "game-history-visibility-title",
                aria_checked: visible(),
                aria_busy: loading(),
                disabled: loading(),
                onclick: move |_| {
                    if *loading.peek() {
                        return;
                    }
                    let next = !visible();
                    loading.set(true);
                    toggle_error.set(None);
                    toggle_success.set(None);
                    spawn(async move {
                        match current_user::set_game_history_visibility(next).await {
                            Ok(()) => {
                                visible.set(next);
                                loading.set(false);
                                toggle_success.set(Some(
                                    "Visibilité de l'historique enregistrée.".to_string(),
                                ));
                            }
                            Err(error) => {
                                loading.set(false);
                                if error.requires_login() {
                                    nav.replace(Route::Login);
                                } else {
                                    toggle_error.set(Some(error.to_string()));
                                }
                            }
                        }
                    });
                },
                if loading() {
                    "Enregistrement..."
                } else if visible() {
                    "Parties visibles par les autres joueurs"
                } else {
                    "Parties masquées pour les autres joueurs"
                }
            }
            if let Some(message) = toggle_success() {
                Feedback { message: Some(FeedbackMessage::success(message)) }
            }
            if let Some(message) = toggle_error() {
                Feedback { message: Some(FeedbackMessage::error(message)) }
            }
        }
    }
}

#[component]
fn Management(error_msg: Signal<String>, email: String, refresh: Signal<u64>) -> Element {
    rsx! {
        div { class: "profile-container management-container",
            div { class: "email-row",
                span { class: "email-label", "Adresse e-mail" }
                span { class: "email", "{email}"}
            }
            DisconnectButton { error_msg }
            UsernameChanger { refresh }
            PasswordChanger {}
        }
    }
}

#[component]
fn DisconnectButton(error_msg: Signal<String>) -> Element {
    let nav = use_navigator();
    let mut logout_button_message = use_signal(|| "Se déconnecter");
    let mut logout_button_loading = use_signal(|| false);
    let logout_fn = move |_evt| {
        if *logout_button_loading.peek() {
            return;
        }
        error_msg.set(String::new());
        logout_button_message.set("Déconnexion...");
        logout_button_loading.set(true);
        spawn(async move {
            match auth::logout().await {
                Ok(()) => _ = nav.push(Route::Login),
                Err(e) => {
                    error_msg.set(e.to_string());
                    logout_button_message.set("Se déconnecter");
                    logout_button_loading.set(false)
                }
            }
        });
    };
    rsx! {
        button { class: "disconnect-button",
            r#type: "button",
            onclick: logout_fn,
            disabled: logout_button_loading(),
            {logout_button_message()}
        }
    }
}

#[component]
fn AccountFormField(
    id: String,
    label: String,
    input_type: String,
    placeholder: String,
    autocomplete: String,
    #[props(default)] required: bool,
    value: Signal<String>,
    on_edit: EventHandler<()>,
) -> Element {
    let mut value = value;
    rsx! {
        label { class: "important-label", r#for: "{id}", "{label}" }
        input {
            id: "{id}",
            class: "important-input",
            r#type: "{input_type}",
            placeholder: "{placeholder}",
            autocomplete: "{autocomplete}",
            required,
            value: "{value}",
            oninput: move |e| {
                on_edit.call(());
                value.set(e.value());
            },
        }
    }
}

#[component]
fn AccountForm(
    trigger_label: String,
    submit_label: String,
    show: Signal<bool>,
    loading: Signal<bool>,
    error: Signal<Option<String>>,
    success: Signal<Option<String>>,
    on_submit: EventHandler<()>,
    children: Element,
) -> Element {
    let mut show = show;
    let mut error = error;
    let mut success = success;

    if show() {
        rsx! {
            form {
                class: "profile-container important-container",
                onsubmit: move |evt| {
                    evt.prevent_default();
                    on_submit.call(());
                },
                {children}
                if let Some(message) = error() {
                    Feedback { message: Some(FeedbackMessage::error(message)) }
                }
                button { class: "important-button",
                    r#type: "submit",
                    disabled: loading(),
                    "{submit_label}"
                }
            }
        }
    } else {
        rsx! {
            if let Some(message) = success() {
                Feedback { message: Some(FeedbackMessage::success(message)) }
            }
            button { class: "important-button",
                r#type: "button",
                onclick: move |_| {
                    error.set(None);
                    success.set(None);
                    show.set(true);
                },
                "{trigger_label}"
            }
        }
    }
}

#[component]
fn UsernameChanger(refresh: Signal<u64>) -> Element {
    let mut access = use_context::<AccessContext>();
    let mut refresh = refresh;
    let mut value = use_signal(String::new);
    let mut password = use_signal(String::new);
    let mut form_error = use_signal(|| Option::<String>::None);
    let mut form_success = use_signal(|| Option::<String>::None);
    let mut show = use_signal(|| false);
    let mut loading = use_signal(|| false);

    let change_username_fn = move |_| {
        if *loading.peek() {
            return;
        }
        form_error.set(None);
        form_success.set(None);
        loading.set(true);
        spawn(async move {
            match auth::change_username(value.to_string(), password.to_string()).await {
                Ok(()) => {
                    password.set(String::new());
                    value.set(String::new());
                    loading.set(false);
                    show.set(false);
                    form_success.set(Some("Nom d'utilisateur mis à jour.".to_string()));
                    refresh += 1;
                    access.refresh();
                }
                Err(e) => {
                    form_error.set(Some(e.to_string()));
                    loading.set(false);
                }
            }
        });
    };

    let clear_feedback = move |_| {
        form_error.set(None);
        form_success.set(None);
    };

    rsx! {
        AccountForm {
            trigger_label: "Changer le nom d'utilisateur".to_string(),
            submit_label: "Changer le nom d'utilisateur".to_string(),
            show,
            loading,
            error: form_error,
            success: form_success,
            on_submit: change_username_fn,
            AccountFormField {
                id: "account-new-username".to_string(),
                label: "Nouveau nom d'utilisateur".to_string(),
                input_type: "text".to_string(),
                placeholder: "Nom d'utilisateur".to_string(),
                autocomplete: "username".to_string(),
                required: true,
                value,
                on_edit: clear_feedback,
            }
            AccountFormField {
                id: "account-username-password".to_string(),
                label: "Mot de passe".to_string(),
                input_type: "password".to_string(),
                placeholder: "Mot de passe".to_string(),
                autocomplete: "current-password".to_string(),
                required: true,
                value: password,
                on_edit: clear_feedback,
            }
        }
    }
}

#[component]
fn PasswordChanger() -> Element {
    let mut password_old = use_signal(String::new);
    let mut password_new = use_signal(String::new);
    let mut form_error = use_signal(|| Option::<String>::None);
    let mut form_success = use_signal(|| Option::<String>::None);
    let mut show = use_signal(|| false);
    let mut loading = use_signal(|| false);

    let change_password_fn = move |_| {
        if *loading.peek() {
            return;
        }
        form_error.set(None);
        form_success.set(None);
        loading.set(true);
        spawn(async move {
            match auth::change_password(password_old.to_string(), password_new.to_string()).await {
                Ok(()) => {
                    password_new.set(String::new());
                    password_old.set(String::new());
                    loading.set(false);
                    show.set(false);
                    form_success.set(Some("Mot de passe mis à jour.".to_string()));
                }
                Err(e) => {
                    form_error.set(Some(e.to_string()));
                    loading.set(false);
                }
            }
        });
    };

    let clear_feedback = move |_| {
        form_error.set(None);
        form_success.set(None);
    };

    rsx! {
        AccountForm {
            trigger_label: "Changer le mot de passe".to_string(),
            submit_label: "Changer le mot de passe".to_string(),
            show,
            loading,
            error: form_error,
            success: form_success,
            on_submit: change_password_fn,
            AccountFormField {
                id: "account-old-password".to_string(),
                label: "Mot de passe actuel".to_string(),
                input_type: "password".to_string(),
                placeholder: "Mot de passe actuel".to_string(),
                autocomplete: "current-password".to_string(),
                required: true,
                value: password_old,
                on_edit: clear_feedback,
            }
            AccountFormField {
                id: "account-new-password".to_string(),
                label: "Nouveau mot de passe".to_string(),
                input_type: "password".to_string(),
                placeholder: "Nouveau mot de passe".to_string(),
                autocomplete: "new-password".to_string(),
                required: true,
                value: password_new,
                on_edit: clear_feedback,
            }
        }
    }
}
