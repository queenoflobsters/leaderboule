use dioxus::prelude::*;

use crate::{
    api::{
        moderation::{self, ModerationUserSummary, MODERATION_USER_PAGE_SIZE},
        types::UserStatus,
        utils,
    },
    client::{
        components::{
            feedback::{Feedback, FeedbackMessage},
            filter_button::FilterButton,
            page_header::PageHeader,
            page_switcher::PageSwitcher,
            refresh_button::RefreshButton,
            search_input::SearchInput,
            stat_tile::{StatTile, StatVariant},
            user_badges::{EnvAdminBadge, RoleBadge, StatusBadge},
        },
        hooks::use_debounced_search,
        page_not_found::PageNotFound,
        route::Route,
    },
};

use super::{
    games::GameAdminCard,
    history::ActivityTimeline,
    redirect_if_login_required,
    sanctions::{PasswordResetPanel, RolePanel, SanctionPanel, StatsEditor, UsernameEditor},
};

/// Page utilisateurs : liste, recherche et filtres.
#[component]
pub fn ModerationUsers() -> Element {
    // La valeur affichée dans l'input est immédiate ; la requête serveur,
    // elle, est déclenchée après le debounce. Cela évite de faire suspendre
    // tout le tableau de bord (et donc de perdre le champ de recherche).
    let mut status_filter = use_signal(|| Option::<UserStatus>::None);
    let mut current_page = use_signal(|| 0u64);
    let mut refresh = use_signal(|| 0u64);
    let on_search_change = use_callback(move |_: String| current_page.set(0));
    let mut search = use_debounced_search(on_search_change);
    let search_query = search.query();

    rsx! {
        div { class: "moderation-container route-container",
            Link { class: "back-link", to: Route::Moderation {}, "← Retour à la modération" }
            PageHeader {
                title: "Liste des utilisateurs".to_string(),
                subtitle: Some(
                    "Inspectez les comptes, corrigez les statistiques et gérez les rôles et sanctions."
                        .to_string(),
                ),
                actions: Some(rsx! {
                    RefreshButton { onclick: move |_| refresh += 1 }
                }),
            }

            div { class: "moderation-toolbar",
                SearchInput {
                    class: "moderation-search".to_string(),
                    value: search.value(),
                    placeholder: "Rechercher par nom ou email...".to_string(),
                    aria_label: "Rechercher un utilisateur".to_string(),
                    on_input: move |value| search.set_input(value),
                    on_clear: move |_| search.clear(),
                }
                div {
                    class: "moderation-filters",
                    role: "group",
                    aria_label: "Filtrer les utilisateurs par statut",
                    FilterButton {
                        label: "Tous".to_string(),
                        active: status_filter().is_none(),
                        onclick: move |_| { current_page.set(0); status_filter.set(None); },
                    }
                    FilterButton {
                        label: "Actifs".to_string(),
                        active: status_filter() == Some(UserStatus::Active),
                        onclick: move |_| { current_page.set(0); status_filter.set(Some(UserStatus::Active)); },
                    }
                    FilterButton {
                        label: "Suspendus".to_string(),
                        active: status_filter() == Some(UserStatus::Suspended),
                        onclick: move |_| { current_page.set(0); status_filter.set(Some(UserStatus::Suspended)); },
                    }
                    FilterButton {
                        label: "Bannis".to_string(),
                        active: status_filter() == Some(UserStatus::Banned),
                        onclick: move |_| { current_page.set(0); status_filter.set(Some(UserStatus::Banned)); },
                    }
                }
            }

            UserList {
                search_query,
                status_filter,
                current_page,
                refresh,
                on_page_change: move |value| current_page.set(value),
            }
        }
    }
}

#[component]
fn UserList(
    search_query: ReadSignal<String>,
    status_filter: ReadSignal<Option<UserStatus>>,
    current_page: ReadSignal<u64>,
    refresh: ReadSignal<u64>,
    on_page_change: EventHandler<u64>,
) -> Element {
    let nav = use_navigator();
    let users_resource = use_resource(move || {
        let _ = refresh();
        let query = search_query();
        let status = status_filter();
        let page = current_page();
        async move { moderation::moderation_list_users(query, status, page).await }
    });
    use_effect(move || {
        if let Some(Err(error)) = users_resource() {
            redirect_if_login_required(nav, &error);
        }
    });

    match users_resource() {
        Some(Ok(user_page)) => rsx! {
            p { class: "moderation-count", "{user_page.total} compte(s)" }
            div { class: "moderation-user-list",
                for user in user_page.items.iter() {
                    UserRow { key: "{user.id}", user: user.clone() }
                }
            }
            if user_page.items.is_empty() {
                Feedback { message: Some(FeedbackMessage::info("Aucun utilisateur trouvé")) }
            }
            if user_page.total > MODERATION_USER_PAGE_SIZE {
                PageSwitcher {
                    current_page: current_page(),
                    total: user_page.total,
                    page_size: MODERATION_USER_PAGE_SIZE,
                    current_page_change: move |value| on_page_change.call(value),
                }
            }
        },
        Some(Err(error)) => rsx! {
            Feedback { message: Some(error.into()) }
        },
        None => rsx! {
            Feedback { message: Some(FeedbackMessage::loading("Chargement...")) }
        },
    }
}

#[component]
fn UserRow(user: ModerationUserSummary) -> Element {
    let member_since = utils::format_date(user.member_since);
    rsx! {
        Link {
            class: "moderation-user-row",
            to: Route::ModerationUser { user_id: user.id.clone() },
            div { class: "moderation-user-main",
                div { class: "moderation-user-name-line",
                    span { class: "moderation-username", "{user.username}" }
                    RoleBadge { role: user.role }
                    StatusBadge { status: user.status }
                    if user.is_env_admin {
                        EnvAdminBadge {}
                    }
                }
                span { class: "moderation-email", "{user.email}" }
                span { class: "moderation-meta", "Membre depuis le {member_since}" }
            }
            div { class: "moderation-user-stats",
                StatTile {
                    label: "Elo".to_string(),
                    value: user.elo.to_string(),
                    variant: StatVariant::Stacked,
                }
                StatTile {
                    label: "Parties".to_string(),
                    value: user.games_played.to_string(),
                    variant: StatVariant::Stacked,
                }
                StatTile {
                    label: "Victoires".to_string(),
                    value: user.games_won.to_string(),
                    variant: StatVariant::Stacked,
                }
            }
        }
    }
}

/// Inspecteur détaillé d'un utilisateur.
#[component]
pub fn ModerationUser(user_id: String) -> Element {
    rsx! { UserInspector { key: "{user_id}", user_id } }
}

#[component]
fn UserInspector(user_id: String) -> Element {
    let refresh = use_signal(|| 0u64);
    let expected_user_id = user_id.clone();

    let nav = use_navigator();
    let detail_resource = use_resource(use_reactive!(|user_id| {
        let id = user_id.clone();
        let _ = refresh();
        async move { moderation::moderation_get_user(id).await }
    }));
    use_effect(move || {
        if let Some(Err(error)) = detail_resource() {
            redirect_if_login_required(nav, &error);
        }
    });

    match detail_resource() {
        Some(Ok(detail)) if detail.user.id.eq_ignore_ascii_case(&expected_user_id) => rsx! {
            div { class: "moderation-container moderation-detail route-container",
                Link { class: "back-link", to: Route::ModerationUsers {}, "← Retour aux utilisateurs" }

                header { class: "moderation-detail-header",
                    div { class: "moderation-identity",
                        h1 { "{detail.user.username}" }
                        div { class: "moderation-badges",
                            RoleBadge { role: detail.user.role }
                            StatusBadge { status: detail.user.status }
                            if detail.user.is_env_admin {
                                EnvAdminBadge {}
                            }
                        }
                        p { class: "moderation-email", "{detail.user.email}" }
                        p { class: "moderation-meta",
                            "Membre depuis le {utils::format_date(detail.user.member_since)}"
                        }
                        if let Some(actor) = &detail.moderated_by {
                            p { class: "moderation-meta", "Dernière modération par {actor}" }
                        }
                    }
                    div { class: "moderation-detail-stats",
                        StatTile {
                            label: "Elo".to_string(),
                            value: detail.user.elo.to_string(),
                            variant: StatVariant::Stacked,
                        }
                        StatTile {
                            label: "Record".to_string(),
                            value: detail.user.best_elo.to_string(),
                            variant: StatVariant::Stacked,
                        }
                        StatTile {
                            label: "Parties".to_string(),
                            value: detail.user.games_played.to_string(),
                            variant: StatVariant::Stacked,
                        }
                        StatTile {
                            label: "Victoires".to_string(),
                            value: detail.user.games_won.to_string(),
                            variant: StatVariant::Stacked,
                        }
                        StatTile {
                            label: "Défaites".to_string(),
                            value: detail.user.games_lost.to_string(),
                            variant: StatVariant::Stacked,
                        }
                        StatTile {
                            label: "Ratio".to_string(),
                            value: format!("{:.1}%", detail.user.win_ratio),
                            variant: StatVariant::Stacked,
                        }
                    }
                }

                div { class: "moderation-grid",
                    SanctionPanel {
                        key: "sanction-{detail.user.id}",
                        user: detail.user.clone(),
                        refresh,
                    }
                    RolePanel {
                        key: "role-{detail.user.id}",
                        user: detail.user.clone(),
                        refresh,
                    }
                    StatsEditor {
                        key: "stats-{detail.user.id}",
                        user: detail.user.clone(),
                        refresh,
                    }
                    UsernameEditor {
                        key: "username-{detail.user.id}",
                        user: detail.user.clone(),
                        refresh,
                    }
                    PasswordResetPanel {
                        key: "password-{detail.user.id}",
                        user: detail.user.clone(),
                        has_password: detail.has_password,
                        must_change_password: detail.must_change_password,
                        is_self: detail.is_self,
                        refresh,
                    }
                }

                section { class: "moderation-panel",
                    h2 { "Historique d'activité" }
                    ActivityTimeline { entries: detail.activity.clone() }
                }

                section { class: "moderation-panel",
                    div { class: "moderation-panel-heading",
                        h2 { "Parties récentes" }
                        Link { class: "important-button", to: Route::ModerationGames {}, "Toutes les parties" }
                    }
                    if detail.games.is_empty() {
                        Feedback { message: Some(FeedbackMessage::info("Aucune partie")) }
                    } else {
                        div { class: "moderation-game-list",
                            for game in detail.games.iter() {
                                GameAdminCard { key: "{game.id}", game: game.clone(), refresh }
                            }
                        }
                    }
                }
            }
        },
        Some(Ok(_)) => rsx! {
            Feedback { message: Some(FeedbackMessage::loading("Chargement de l'inspecteur...")) }
        },
        Some(Err(error)) if error.is_forbidden() => rsx! {
            PageNotFound { segments: vec![], animated: false }
        },
        Some(Err(error)) => rsx! {
            div { class: "moderation-container route-container",
                Link { class: "back-link", to: Route::ModerationUsers {}, "← Retour aux utilisateurs" }
                Feedback { message: Some(error.into()) }
            }
        },
        None => rsx! {
            Feedback { message: Some(FeedbackMessage::loading("Chargement de l'inspecteur...")) }
        },
    }
}
