use std::{cell::RefCell, rc::Rc};

use dioxus::{core::Task, prelude::*};

use crate::{
    api::{
        auth,
        db::current_user::{self, UserProfile},
        utils,
    },
    client::{
        access::AccessContext,
        components::{
            feedback::{Feedback, FeedbackMessage},
            icons::{IconAccount, IconMonitor, IconMoon, IconSun},
            stat_tile::{StatAccent, StatIcon, StatTile, StatVariant},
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
        Some(Ok(profile)) => rsx! {
            div { class: "account-container route-container",
                AccountTitle { username: &profile.username, member_since: profile.member_since }
                ProfileStats { profile: profile.clone() }
                ThemeSwitcher {}

                if !error_msg().is_empty() {
                    Feedback { message: Some(FeedbackMessage::error(error_msg())) }
                }

                Management { error_msg, email: profile.email.clone(), refresh }
            }
        },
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
fn AccountTitle(username: String, member_since: u64) -> Element {
    let date = utils::format_date(member_since);
    rsx! {
        header { class: "account-header",
            IconAccount { class: "account-icon".to_string() }
            h1 { class: "username-title",
                {username}
            }
            p { class: "member-since-title",
                "Membre depuis {date}"
            }
        }
    }
}

#[component]
fn ProfileStats(profile: UserProfile) -> Element {
    rsx! {
        div { class: "profile-container stats-container",
            StatTile {
                label: "Elo".to_string(),
                value: profile.elo.to_string(),
                variant: StatVariant::Primary,
                accent: StatAccent::Elo,
                glow: true,
            }
            StatTile {
                label: "Record".to_string(),
                value: profile.best_elo.to_string(),
                variant: StatVariant::Secondary,
                accent: StatAccent::Elo,
                glow: true,
            }
            StatTile {
                label: "Classement".to_string(),
                value: profile.rank.unwrap_or(0).to_string(),
                variant: StatVariant::Secondary,
                icon: Some(StatIcon::Rank),
                accent: StatAccent::Rank,
                glow: true,
            }
        }
        div { class: "profile-container stats-container",
            StatTile {
                label: "Parties jouées".to_string(),
                value: profile.games_played.to_string(),
                variant: StatVariant::Primary,
                icon: Some(StatIcon::GamesPlayed),
                accent: StatAccent::GamesPlayed,
                glow: true,
            }
            StatTile {
                label: "Gagnées".to_string(),
                value: profile.games_won.to_string(),
                variant: StatVariant::Secondary,
                icon: Some(StatIcon::GamesWon),
                accent: StatAccent::GamesWon,
                glow: true,
            }
            StatTile {
                label: "Perdues".to_string(),
                value: profile.games_lost.to_string(),
                variant: StatVariant::Secondary,
                icon: Some(StatIcon::GamesLost),
                accent: StatAccent::GamesLostAccent,
                glow: true,
            }
            StatTile {
                label: "Ratio".to_string(),
                value: format!("{:.1}", profile.win_ratio),
                variant: StatVariant::Secondary,
                icon: Some(StatIcon::WinRatio),
                accent: StatAccent::WinRatio,
                glow: true,
            }
        }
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
                    "Clair, sombre, ou automatique selon les réglages de ton appareil."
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
fn Management(error_msg: Signal<String>, email: String, refresh: Signal<u64>) -> Element {
    rsx! {
        div { class: "profile-container management-container",
            div { class: "email-row",
                span { class: "email-label", "e-mail" }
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
    let mut logout_button_message = use_signal(|| "Déconnexion");
    let mut logout_button_loading = use_signal(|| false);
    let logout_fn = move |_evt| {
        spawn(async move {
            logout_button_message.set("Chargement...");
            logout_button_loading.set(true);
            match auth::logout().await {
                Ok(()) => _ = nav.push(Route::Login),
                Err(e) => {
                    error_msg.set(e.to_string());
                    logout_button_message.set("Déconnexion");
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
fn UsernameChanger(refresh: Signal<u64>) -> Element {
    let mut access = use_context::<AccessContext>();
    let mut refresh = refresh;
    let mut value = use_signal(String::new);
    let mut password = use_signal(String::new);
    let mut form_error = use_signal(|| Option::<String>::None);
    let mut form_success = use_signal(|| Option::<String>::None);
    let mut show = use_signal(|| false);
    let mut loading = use_signal(|| false);

    let change_username_fn = move |_evt| {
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

    if show() {
        rsx! {
            div { class: "profile-container important-container",
                label { class: "important-label", r#for: "account-new-username",
                    "Nouveau nom d'utilisateur"
                }
                input {
                    id: "account-new-username",
                    class: "important-input",
                    r#type: "text",
                    placeholder: "Nom d'utilisateur",
                    value: "{value}",
                    oninput: move |e| {
                        form_error.set(None);
                        form_success.set(None);
                        value.set(e.value());
                    },
                }
                label { class: "important-label", r#for: "account-username-password",
                    "Mot de passe"
                }
                input {
                    id: "account-username-password",
                    class: "important-input",
                    r#type: "password",
                    placeholder: "Mot de passe",
                    value: "{password}",
                    oninput: move |e| {
                        form_error.set(None);
                        form_success.set(None);
                        password.set(e.value());
                    },
                }
                if let Some(error) = form_error() {
                    Feedback { message: Some(FeedbackMessage::error(error)) }
                }
                button { class: "important-button",
                    r#type: "button",
                    disabled: loading(),
                    onclick: change_username_fn,
                    "Changer le nom d'utilisateur"
                }
            }
        }
    } else {
        rsx! {
            if let Some(success) = form_success() {
                Feedback { message: Some(FeedbackMessage::success(success)) }
            }
            button { class: "important-button",
                r#type: "button",
                onclick: move |_| {
                    form_error.set(None);
                    form_success.set(None);
                    show.set(true);
                },
                "Changer le nom d'utilisateur"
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

    let change_password_fn = move |_evt| {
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

    if show() {
        rsx! {
            div { class: "profile-container important-container",
                label { class: "important-label", r#for: "account-old-password",
                    "Mot de passe actuel"
                }
                input {
                    id: "account-old-password",
                    class: "important-input",
                    r#type: "password",
                    placeholder: "Mot de passe actuel",
                    value: "{password_old}",
                    oninput: move |e| {
                        form_error.set(None);
                        form_success.set(None);
                        password_old.set(e.value());
                    },
                }
                label { class: "important-label", r#for: "account-new-password",
                    "Nouveau mot de passe"
                }
                input {
                    id: "account-new-password",
                    class: "important-input",
                    r#type: "password",
                    placeholder: "Nouveau mot de passe",
                    value: "{password_new}",
                    oninput: move |e| {
                        form_error.set(None);
                        form_success.set(None);
                        password_new.set(e.value());
                    },
                }
                if let Some(error) = form_error() {
                    Feedback { message: Some(FeedbackMessage::error(error)) }
                }
                button { class: "important-button",
                    r#type: "button",
                    disabled: loading(),
                    onclick: change_password_fn,
                    "Changer le mot de passe"
                }
            }
        }
    } else {
        rsx! {
            if let Some(success) = form_success() {
                Feedback { message: Some(FeedbackMessage::success(success)) }
            }
            button { class: "important-button",
                r#type: "button",
                onclick: move |_| {
                    form_error.set(None);
                    form_success.set(None);
                    show.set(true);
                },
                "Changer le mot de passe"
            }
        }
    }
}
