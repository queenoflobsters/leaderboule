use dioxus::prelude::*;

use crate::{
    api::{
        auth,
        db::current_user::{self, UserProfile},
        utils,
    },
    client::{
        components::icons::{
            IconAccount, IconBrokenHeart, IconHash, IconMonitor, IconMoon, IconPercent, IconSun,
            IconTotal, IconTrophy,
        },
        route::Route,
        theme::{self, ThemeMode},
    },
};

fn hard_reload() {
    #[cfg(target_arch = "wasm32")] // make rust-analyzer ignore the block
    #[cfg(feature = "web")]
    if let Some(window) = web_sys::window() {
        _ = window.location().reload();
    }
}

#[component]
pub fn Account() -> Element {
    let profile_hook = use_server_future(current_user::get_profile)?;
    let mut error_msg = use_signal(String::new);
    let profile = match profile_hook() {
        Some(Ok(profile)) => profile,
        Some(Err(e)) => {
            error_msg.set(e.to_string());
            UserProfile {
                username: "ERREUR".to_string(),
                ..Default::default()
            }
        }
        None => UserProfile {
            username: "Chargement...".to_string(),
            ..Default::default()
        },
    };

    rsx! {
            div { class: "account-container route-container",
                AccountTitle { username: &profile.username, member_since: profile.member_since }
                ProfileStats { profile: profile.clone() }
                ThemeSwitcher {}

                { if !error_msg.is_empty() { rsx! {
                    p { class: "error-message", {error_msg()}}
                }} else { rsx!{} } }

                Management { error_msg, email: &profile.email }

        }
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
            span { class: "primary-stat",
                span { class: "stat-title", "Elo"}
                span { class: "stat-elo cool-glow", "{profile.elo}"}
            }
            span { class: "secondary-stat",
                span { class: "stat-title", "Record  "}
                span { class: "stat-elo cool-glow", "{profile.best_elo}"}
            }
            span { class: "secondary-stat",
                span { class: "stat-title", "Classement"}
                IconHash { class: "stat-rank cool-glow icon".to_string() }
                span { class: "stat-rank cool-glow", "{profile.rank.unwrap_or(0)}" }
            }
        }
        div { class: "profile-container stats-container",
            span { class: "primary-stat",
                span { class: "stat-title", "Parties jouées" }
                IconTotal { class: "icon stat-games-played cool-glow".to_string() }
                span { class : "stat-games-played cool-glow", "{profile.games_played}" }
            }
            span { class: "secondary-stat",
                span { class: "stat-title", "Gagnées"}
                IconTrophy { class: "icon stat-games-won cool-glow".to_string() }
                span { class: "stat-games-won cool-glow", "{profile.games_won}" }
            }
            span { class: "secondary-stat",
                span { class: "stat-title", "Perdues"}
                IconBrokenHeart { class: "icon stat-games-lost cool-glow".to_string() }
                span { class: "stat-games-lost cool-glow", "{profile.games_lost}" }
            }
            span { class: "secondary-stat",
                span { class: "stat-title", "Ratio"}
                IconPercent { class: "icon stat-win-ratio cool-glow".to_string() }
                span { class: "stat-win-ratio cool-glow", "{profile.win_ratio:.1}" }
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
fn Management(error_msg: Signal<String>, email: String) -> Element {
    rsx! {
        div { class: "profile-container management-container",
            div { class: "email-row",
                span { class: "email-label", "e-mail" }
                span { class: "email", "{email}"}
            }
            DisconnectButton { error_msg }
            UsernameChanger {}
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
fn UsernameChanger() -> Element {
    let mut value = use_signal(String::new);
    let mut password = use_signal(String::new);
    let mut form_error = use_signal(|| Option::<String>::None);
    let mut show = use_signal(|| false);
    let mut loading = use_signal(|| false);

    let change_username_fn = move |_evt| {
        form_error.set(None);
        loading.set(true);
        spawn(async move {
            match auth::change_username(value.to_string(), password.to_string()).await {
                Ok(Ok(())) => {
                    password.set(String::new());
                    value.set(String::new());
                    loading.set(false);
                    hard_reload();
                }
                Ok(Err(e)) => {
                    form_error.set(Some(e));
                    loading.set(false);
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
                span { "Nouveau nom d'utilisateur" }
                input {
                    class: "important-input",
                    r#type: "username",
                    placeholder: "Nom d'utilisateur",
                    value: "{value}",
                    oninput: move |e| {
                        form_error.set(None);
                        value.set(e.value());
                    },
                }
                span { "Mot de passe" }
                input {
                    class: "important-input",
                    r#type: "password",
                    placeholder: "Mot de passe",
                    value: "{password}",
                    oninput: move |e| {
                        form_error.set(None);
                        password.set(e.value());
                    },
                }
                if let Some(error) = form_error() {
                    p { class: "form-error", role: "alert", "{error}" }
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
            button { class: "important-button",
                r#type: "button",
                onclick: move |_| {
                    form_error.set(None);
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
    let mut show = use_signal(|| false);
    let mut loading = use_signal(|| false);

    let change_password_fn = move |_evt| {
        form_error.set(None);
        loading.set(true);
        spawn(async move {
            match auth::change_password(password_old.to_string(), password_new.to_string()).await {
                Ok(Ok(())) => {
                    password_new.set(String::new());
                    password_old.set(String::new());
                    loading.set(false);
                    hard_reload();
                }
                Ok(Err(e)) => {
                    form_error.set(Some(e));
                    loading.set(false);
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
                span { "Mot de passe actuel" }
                input {
                    class: "important-input",
                    r#type: "password",
                    placeholder: "Mot de passe actuel",
                    value: "{password_old}",
                    oninput: move |e| {
                        form_error.set(None);
                        password_old.set(e.value());
                    },
                }
                span { "Nouveau mot de passe" }
                input {
                    class: "important-input",
                    r#type: "password",
                    placeholder: "Nouveau mot de passe",
                    value: "{password_new}",
                    oninput: move |e| {
                        form_error.set(None);
                        password_new.set(e.value());
                    },
                }
                if let Some(error) = form_error() {
                    p { class: "form-error", role: "alert", "{error}" }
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
            button { class: "important-button",
                r#type: "button",
                onclick: move |_| {
                    form_error.set(None);
                    show.set(true);
                },
                "Changer le mot de passe"
            }
        }
    }
}
