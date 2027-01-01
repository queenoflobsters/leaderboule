//! Interface d'administration et de modération.
//!
//! Toutes les pages sont protégées côté client par le layout partagé
//! `ModerationLayout` (garde `AdminOnly`) et côté serveur par
//! `access::require_admin`. Le middleware HTTP ajoute une troisième barrière
//! pour les appels directs aux server functions et les navigations de page.

use dioxus::{prelude::*, router::Navigator};

use crate::{
    api::{
        db::{current_user, global},
        error::AppError,
        moderation::{
            self, ActivityEntry, GameEditInput, ModerationGamePlayer, ModerationGameSummary,
            ModerationUserSummary, SanctionInput, UserStatsUpdate, MODERATION_GAME_PAGE_SIZE,
            MODERATION_USER_PAGE_SIZE,
        },
        types::{SanctionKind, UserRole, UserStatus},
        utils,
        validation::sanitize_username,
    },
    client::{
        components::{
            confirm_action::ConfirmAction,
            feedback::{Feedback, FeedbackMessage},
            filter_button::FilterButton,
            game_card::{GameCard, GameCardPlayer, GameCardVariant},
            icons::IconShield,
            page_header::PageHeader,
            page_switcher::PageSwitcher,
            refresh_button::RefreshButton,
            search_input::SearchInput,
            stat_tile::{StatTile, StatVariant},
            team_entry::TeamEntry,
            user_badges::{EnvAdminBadge, RoleBadge, StatusBadge},
        },
        hooks::use_debounced_search,
        page_not_found::PageNotFound,
        route::Route,
    },
};

fn redirect_if_login_required(nav: Navigator, error: &AppError) {
    if error.requires_login() {
        nav.replace(Route::Login);
    }
}

/// Garde de route côté client : un non-admin voit la 404.
#[component]
fn AdminOnly(children: Element) -> Element {
    let nav = use_navigator();
    let access = use_server_future(current_user::get_access)?;
    use_effect(move || {
        if matches!(access(), Some(Err(error)) if error.requires_login()) {
            nav.replace(Route::Login);
        }
    });

    match access() {
        Some(Ok(info)) if info.is_admin => rsx! { {children} },
        Some(Ok(_)) => rsx! { PageNotFound { segments: vec![], animated: false } },
        Some(Err(error)) if error.is_forbidden() => rsx! {
            PageNotFound { segments: vec![], animated: false }
        },
        Some(Err(error)) if error.requires_login() => rsx! {
            Feedback { message: Some(FeedbackMessage::loading("Redirection vers la connexion...")) }
        },
        Some(Err(error)) if error.is_retryable() => rsx! {
            Feedback { message: Some(error.into()) }
        },
        Some(Err(error)) => rsx! {
            Feedback { message: Some(error.into()) }
        },
        None => rsx! {
            Feedback { message: Some(FeedbackMessage::loading("Vérification des droits...")) }
        },
    }
}

/// Layout partagé des routes de modération : la garde admin est montée une
/// seule fois pour toutes les pages enfants.
#[component]
pub fn ModerationLayout() -> Element {
    rsx! {
        AdminOnly {
            Outlet::<Route> {}
        }
    }
}

fn short_id(id: &str) -> String {
    id.chars().take(8).collect()
}

/// Hub de modération : trois destinations sans requête de données.
#[component]
pub fn Moderation() -> Element {
    rsx! {
        div { class: "moderation-container route-container",
            PageHeader {
                title: "Modération".to_string(),
                subtitle: Some(
                    "Choisissez une destination : éditer les parties, gérer les utilisateurs ou consulter l'historique."
                        .to_string(),
                ),
                icon: Some(rsx! { IconShield {} }),
            }

            nav { class: "moderation-hub", aria_label: "Destinations de modération",
                Link { class: "moderation-hub-card", to: Route::ModerationGames {},
                    span { class: "moderation-hub-card-title", "Éditeur de parties" }
                    span { class: "moderation-hub-card-description",
                        "Recherchez une partie par joueur ou identifiant, puis corrigez-la."
                    }
                    span { class: "moderation-hub-card-action", "Voir les parties →" }
                }
                Link { class: "moderation-hub-card", to: Route::ModerationUsers {},
                    span { class: "moderation-hub-card-title", "Liste des utilisateurs" }
                    span { class: "moderation-hub-card-description",
                        "Inspectez les comptes, corrigez les statistiques et gérez les rôles et sanctions."
                    }
                    span { class: "moderation-hub-card-action", "Voir les utilisateurs →" }
                }
                Link { class: "moderation-hub-card", to: Route::ModerationHistory {},
                    span { class: "moderation-hub-card-title", "Historique" }
                    span { class: "moderation-hub-card-description",
                        "Consultez les dernières actions de modération."
                    }
                    span { class: "moderation-hub-card-action", "Voir l'historique →" }
                }
            }
        }
    }
}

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
                div { class: "moderation-filters",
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

            SuspenseBoundary {
                fallback: |_| rsx! {
                    Feedback { message: Some(FeedbackMessage::loading("Patience...")) }
                },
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
}

/// Historique des actions de modération.
#[component]
pub fn ModerationHistory() -> Element {
    let mut refresh = use_signal(|| 0u64);

    rsx! {
        div { class: "moderation-container route-container",
            Link { class: "back-link", to: Route::Moderation {}, "← Retour à la modération" }
            PageHeader {
                title: "Historique de modération".to_string(),
                subtitle: Some("Consultez les dernières actions de modération.".to_string()),
                actions: Some(rsx! {
                    RefreshButton { onclick: move |_| refresh += 1 }
                }),
            }

            SuspenseBoundary {
                fallback: |_| rsx! {
                    Feedback { message: Some(FeedbackMessage::loading("Patience...")) }
                },
                RecentAudit { refresh }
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
    let users_resource = use_server_future(move || {
        let _ = refresh();
        let query = search_query();
        let status = status_filter();
        let page = current_page();
        async move { moderation::moderation_list_users(query, status, page).await }
    })?;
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
                    current_page: user_page.page,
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

#[component]
fn RecentAudit(refresh: ReadSignal<u64>) -> Element {
    let nav = use_navigator();
    let audit_resource = use_server_future(move || {
        let _ = refresh();
        async move { moderation::moderation_recent_audit(0).await }
    })?;
    use_effect(move || {
        if let Some(Err(error)) = audit_resource() {
            redirect_if_login_required(nav, &error);
        }
    });

    match audit_resource() {
        Some(Ok(page)) => rsx! {
            p { class: "moderation-count", "{page.total} action(s)" }
            if page.items.is_empty() {
                Feedback { message: Some(FeedbackMessage::info("Aucune action de modération")) }
            } else {
                section { class: "moderation-panel",
                    div { class: "moderation-timeline",
                        for entry in page.items.iter() {
                            div { class: "timeline-entry", key: "{entry.id}",
                                span { class: "timeline-dot moderation" }
                                div { class: "timeline-content",
                                    span { class: "timeline-label", "{entry.action}" }
                                    span { class: "timeline-detail",
                                        { match &entry.target_username {
                                            Some(target) => format!("{} → {} · {}", entry.actor_username, target, entry.details),
                                            None => format!("{} · {}", entry.actor_username, entry.details),
                                        } }
                                    }
                                    span { class: "timeline-date", "{utils::format_date_and_hour(entry.created_at)}" }
                                }
                            }
                        }
                    }
                }
            }
        },
        Some(Err(error)) if error.requires_login() => rsx! {
            Feedback { message: Some(FeedbackMessage::loading("Redirection vers la connexion...")) }
        },
        Some(Err(error)) => rsx! {
            Feedback { message: Some(error.into()) }
        },
        None => rsx! {
            Feedback { message: Some(FeedbackMessage::loading("Chargement...")) }
        },
    }
}

/// Inspecteur détaillé d'un utilisateur.
#[component]
pub fn ModerationUser(user_id: String) -> Element {
    rsx! { UserInspector { user_id } }
}

#[component]
fn UserInspector(user_id: String) -> Element {
    let refresh = use_signal(|| 0u64);
    let id_for_future = user_id.clone();

    let nav = use_navigator();
    let detail_resource = use_server_future(move || {
        let _ = refresh();
        let id = id_for_future.clone();
        async move { moderation::moderation_get_user(id).await }
    })?;
    use_effect(move || {
        if let Some(Err(error)) = detail_resource() {
            redirect_if_login_required(nav, &error);
        }
    });

    match detail_resource() {
        Some(Ok(detail)) => rsx! {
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
                    SanctionPanel { user: detail.user.clone(), refresh }
                    RolePanel { user: detail.user.clone(), refresh }
                    StatsEditor {
                        key: "{detail.user.id}-{detail.user.elo}-{detail.user.best_elo}-{detail.user.games_played}-{detail.user.games_won}",
                        user: detail.user.clone(),
                        refresh,
                    }
                    UsernameEditor {
                        key: "{detail.user.id}-{detail.user.username}",
                        user: detail.user.clone(),
                        refresh,
                    }
                    PasswordResetPanel {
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

fn parse_duration(value: &str) -> Option<u64> {
    match value {
        "" => None,
        value => value.parse::<u64>().ok(),
    }
}

#[allow(clippy::too_many_arguments)]
async fn apply_sanction_request(
    user_id: String,
    kind: SanctionKind,
    reason_value: String,
    duration_hours: Option<u64>,
    mut loading: Signal<bool>,
    mut feedback: Signal<Option<FeedbackMessage>>,
    mut refresh: Signal<u64>,
    mut reason_signal: Signal<String>,
    nav: Navigator,
) {
    let sanction = SanctionInput {
        kind,
        reason: reason_value,
        duration_hours: if matches!(kind, SanctionKind::Suspend) {
            duration_hours
        } else {
            None
        },
    };

    match moderation::moderation_apply_sanction(user_id, sanction).await {
        Ok(()) => {
            reason_signal.set(String::new());
            feedback.set(Some(FeedbackMessage::success(
                "Sanction appliquée. Les sessions ont été fermées.",
            )));
            refresh += 1;
        }
        Err(error) => {
            redirect_if_login_required(nav, &error);
            feedback.set(Some(error.into()));
        }
    }
    loading.set(false);
}

#[component]
fn SanctionPanel(user: ModerationUserSummary, refresh: Signal<u64>) -> Element {
    let nav = use_navigator();
    let mut reason = use_signal(String::new);
    let mut duration = use_signal(|| "24".to_string());
    let mut loading = use_signal(|| false);
    let suspend_confirm = use_signal(|| false);
    let ban_confirm = use_signal(|| false);
    let mut feedback = use_signal(|| Option::<FeedbackMessage>::None);
    let user_id = user.id.clone();

    let submit_suspend = {
        let user_id = user_id.clone();
        move |_| {
            let user_id = user_id.clone();
            let reason_value = reason();
            let duration_value = parse_duration(&duration());
            loading.set(true);
            feedback.set(None);
            spawn(async move {
                apply_sanction_request(
                    user_id,
                    SanctionKind::Suspend,
                    reason_value,
                    duration_value,
                    loading,
                    feedback,
                    refresh,
                    reason,
                    nav,
                )
                .await;
            });
        }
    };
    let submit_ban = {
        let user_id = user.id.clone();
        move |_| {
            let user_id = user_id.clone();
            let reason_value = reason();
            loading.set(true);
            feedback.set(None);
            spawn(async move {
                apply_sanction_request(
                    user_id,
                    SanctionKind::Ban,
                    reason_value,
                    None,
                    loading,
                    feedback,
                    refresh,
                    reason,
                    nav,
                )
                .await;
            });
        }
    };

    let lift = {
        let user_id = user.id.clone();
        move |_| {
            let user_id = user_id.clone();
            loading.set(true);
            feedback.set(None);
            spawn(async move {
                match moderation::moderation_lift_sanction(user_id).await {
                    Ok(()) => {
                        feedback.set(Some(FeedbackMessage::success("Sanction levée.")));
                        refresh += 1;
                    }
                    Err(error) => {
                        redirect_if_login_required(nav, &error);
                        feedback.set(Some(error.into()));
                    }
                }
                loading.set(false);
            });
        }
    };

    rsx! {
        section { class: "moderation-panel",
            h2 { "Sanction" }
            div { class: "sanction-state",
                StatusBadge { status: user.status }
                if let Some(until) = user.suspended_until {
                    span { class: "moderation-meta",
                        "Jusqu'au {utils::format_date_and_hour(until)}"
                    }
                }
            }
            if let Some(reason_text) = &user.status_reason {
                p { class: "sanction-reason", "Motif : {reason_text}" }
            }

            label { class: "moderation-label", r#for: "sanction-reason", "Motif" }
            textarea {
                id: "sanction-reason",
                class: "moderation-textarea",
                placeholder: "Expliquez la raison de la sanction...",
                value: "{reason}",
                oninput: move |evt| reason.set(evt.value()),
            }

            if !ban_confirm() {
                label { class: "moderation-label", r#for: "sanction-duration", "Durée de suspension" }
                select {
                    id: "sanction-duration",
                    class: "moderation-select",
                    value: "{duration}",
                    onchange: move |evt| duration.set(evt.value()),
                    option { value: "", "Indéterminée" }
                    option { value: "1", "1 heure" }
                    option { value: "24", "24 heures" }
                    option { value: "168", "7 jours" }
                    option { value: "720", "30 jours" }
                    option { value: "8760", "1 an" }
                }
            }

            Feedback { message: feedback() }

            div { class: "moderation-button-row",
                ConfirmAction {
                    armed: suspend_confirm,
                    label: "Suspendre".to_string(),
                    confirm_label: "Confirmer la suspension".to_string(),
                    class: "important-button warning-button".to_string(),
                    confirm_class: "important-button danger-button".to_string(),
                    disabled: loading(),
                    on_confirm: submit_suspend,
                }
                ConfirmAction {
                    armed: ban_confirm,
                    label: "Bannir".to_string(),
                    confirm_label: "Confirmer le bannissement".to_string(),
                    class: "important-button danger-button".to_string(),
                    disabled: loading(),
                    on_confirm: submit_ban,
                }
                if !user.status.is_active() {
                    button {
                        class: "important-button",
                        r#type: "button",
                        disabled: loading(),
                        onclick: lift,
                        "Lever la sanction"
                    }
                }
            }
        }
    }
}

async fn update_role_request(
    user_id: String,
    new_role: UserRole,
    mut loading: Signal<bool>,
    mut feedback: Signal<Option<FeedbackMessage>>,
    mut refresh: Signal<u64>,
    nav: Navigator,
) {
    match moderation::moderation_set_role(user_id, new_role).await {
        Ok(()) => {
            feedback.set(Some(FeedbackMessage::success("Rôle mis à jour.")));
            refresh += 1;
        }
        Err(error) => {
            redirect_if_login_required(nav, &error);
            feedback.set(Some(error.into()));
        }
    }
    loading.set(false);
}

#[component]
fn RolePanel(user: ModerationUserSummary, refresh: Signal<u64>) -> Element {
    let nav = use_navigator();
    let mut loading = use_signal(|| false);
    let demote_confirm = use_signal(|| false);
    let mut feedback = use_signal(|| Option::<FeedbackMessage>::None);
    let is_admin_role = user.role.is_admin();
    let can_change = !user.is_env_admin;
    let user_id = user.id.clone();

    let promote = {
        let user_id = user_id.clone();
        move |_| {
            if *loading.peek() {
                return;
            }
            loading.set(true);
            feedback.set(None);
            let user_id = user_id.clone();
            spawn(async move {
                update_role_request(user_id, UserRole::Admin, loading, feedback, refresh, nav)
                    .await;
            });
        }
    };
    let demote = {
        let user_id = user_id.clone();
        move |_| {
            if *loading.peek() {
                return;
            }
            loading.set(true);
            feedback.set(None);
            let user_id = user_id.clone();
            spawn(async move {
                update_role_request(user_id, UserRole::User, loading, feedback, refresh, nav).await;
            });
        }
    };

    rsx! {
        section { class: "moderation-panel",
            h2 { "Rôle" }
            div { class: "sanction-state",
                RoleBadge { role: user.role }
                if user.is_env_admin {
                    EnvAdminBadge {}
                }
            }
            if user.is_env_admin {
                p { class: "moderation-hint",
                    "Ce compte est toujours administrateur via la variable ADMIN_EMAILS."
                }
            } else {
                p { class: "moderation-hint",
                    if is_admin_role {
                        "Une rétrogradation retire immédiatement l'accès à la modération."
                    } else {
                        "Un administrateur peut inspecter tous les comptes et modifier les parties."
                    }
                }
            }
            Feedback { message: feedback() }
            if is_admin_role {
                ConfirmAction {
                    armed: demote_confirm,
                    label: "Rétrograder en utilisateur".to_string(),
                    confirm_label: "Confirmer la rétrogradation".to_string(),
                    class: "important-button danger-button".to_string(),
                    confirm_class: "important-button danger-button".to_string(),
                    disabled: loading() || !can_change,
                    on_confirm: demote,
                }
            } else {
                button {
                    class: "important-button",
                    r#type: "button",
                    disabled: loading() || !can_change,
                    onclick: promote,
                    "Promouvoir administrateur"
                }
            }
        }
    }
}

#[component]
fn StatsEditor(user: ModerationUserSummary, refresh: Signal<u64>) -> Element {
    let nav = use_navigator();
    let mut elo = use_signal(|| user.elo);
    let mut best_elo = use_signal(|| user.best_elo);
    let mut games_played = use_signal(|| user.games_played);
    let mut games_won = use_signal(|| user.games_won);
    let mut loading = use_signal(|| false);
    let mut feedback = use_signal(|| Option::<FeedbackMessage>::None);
    let user_id = user.id.clone();

    let derived_lost = (games_played() - games_won()).max(0);
    let derived_ratio = if games_played() > 0 {
        games_won() as f32 * 100.0 / games_played() as f32
    } else {
        0.0
    };

    let save = move |_| {
        if elo() < 0 {
            feedback.set(Some(FeedbackMessage::error(
                "L'Elo ne peut pas être négatif.",
            )));
            return;
        }
        if games_played() < 0 {
            feedback.set(Some(FeedbackMessage::error(
                "Le nombre de parties ne peut pas être négatif.",
            )));
            return;
        }
        if games_won() < 0 || games_won() > games_played() {
            feedback.set(Some(FeedbackMessage::error(
                "Les victoires doivent être comprises entre 0 et le nombre de parties jouées.",
            )));
            return;
        }
        if best_elo() < elo() {
            feedback.set(Some(FeedbackMessage::error(
                "Le record d'Elo doit être supérieur ou égal à l'Elo actuel.",
            )));
            return;
        }

        let user_id = user_id.clone();
        let update = UserStatsUpdate {
            elo: elo(),
            best_elo: best_elo(),
            games_played: games_played(),
            games_won: games_won(),
        };
        loading.set(true);
        feedback.set(None);
        spawn(async move {
            match moderation::moderation_update_stats(user_id, update).await {
                Ok(()) => {
                    feedback.set(Some(FeedbackMessage::success("Statistiques enregistrées.")));
                    refresh += 1;
                }
                Err(error) => {
                    redirect_if_login_required(nav, &error);
                    feedback.set(Some(error.into()));
                }
            }
            loading.set(false);
        });
    };

    rsx! {
        section { class: "moderation-panel",
            h2 { "Statistiques" }
            div { class: "moderation-form-grid",
                label { class: "moderation-field",
                    span { "Elo" }
                    input {
                        class: "important-input",
                        r#type: "number",
                        min: "0",
                        value: "{elo}",
                        oninput: move |evt| elo.set(evt.value().parse::<i64>().unwrap_or(0)),
                    }
                }
                label { class: "moderation-field",
                    span { "Record d'Elo" }
                    input {
                        class: "important-input",
                        r#type: "number",
                        min: "0",
                        value: "{best_elo}",
                        oninput: move |evt| best_elo.set(evt.value().parse::<i64>().unwrap_or(0)),
                    }
                }
                label { class: "moderation-field",
                    span { "Parties jouées" }
                    input {
                        class: "important-input",
                        r#type: "number",
                        min: "0",
                        value: "{games_played}",
                        oninput: move |evt| games_played.set(evt.value().parse::<i64>().unwrap_or(0)),
                    }
                }
                label { class: "moderation-field",
                    span { "Victoires" }
                    input {
                        class: "important-input",
                        r#type: "number",
                        min: "0",
                        value: "{games_won}",
                        oninput: move |evt| games_won.set(evt.value().parse::<i64>().unwrap_or(0)),
                    }
                }
            }
            p { class: "moderation-derived",
                "Défaites calculées : {derived_lost} · Ratio : {derived_ratio:.1}%"
            }
            Feedback { message: feedback() }
            button {
                class: "important-button",
                r#type: "button",
                disabled: loading(),
                onclick: save,
                "Enregistrer les statistiques"
            }
        }
    }
}

#[component]
fn UsernameEditor(user: ModerationUserSummary, refresh: Signal<u64>) -> Element {
    let nav = use_navigator();
    let mut value = use_signal(|| user.username.clone());
    let mut loading = use_signal(|| false);
    let mut feedback = use_signal(|| Option::<FeedbackMessage>::None);
    let user_id = user.id.clone();
    let sanitized = sanitize_username(&value());
    let show_preview = !sanitized.is_empty() && sanitized != value();

    let sanitize = {
        let sanitized = sanitized.clone();
        move |_| value.set(sanitized.clone())
    };

    let save = move |_| {
        let user_id = user_id.clone();
        let new_username = value();
        if new_username.trim().is_empty() {
            feedback.set(Some(FeedbackMessage::error(
                "Le nom d'utilisateur est vide.",
            )));
            return;
        }
        loading.set(true);
        feedback.set(None);
        spawn(async move {
            match moderation::moderation_change_username(user_id, new_username).await {
                Ok(applied) => {
                    value.set(applied);
                    feedback.set(Some(FeedbackMessage::success(
                        "Nom d'utilisateur mis à jour.",
                    )));
                    refresh += 1;
                }
                Err(error) => {
                    redirect_if_login_required(nav, &error);
                    feedback.set(Some(error.into()));
                }
            }
            loading.set(false);
        });
    };

    rsx! {
        section { class: "moderation-panel",
            h2 { "Nom d'utilisateur" }
            label { class: "moderation-field",
                span { "Nom actuel : {user.username}" }
                input {
                    class: "important-input",
                    r#type: "text",
                    maxlength: "32",
                    value: "{value}",
                    oninput: move |evt| value.set(evt.value()),
                }
            }
            if show_preview {
                p { class: "moderation-hint",
                    "Version assainie : « {sanitized} »"
                }
            }
            Feedback { message: feedback() }
            div { class: "moderation-button-row",
                button {
                    class: "important-button",
                    r#type: "button",
                    disabled: loading() || !show_preview,
                    onclick: sanitize,
                    "Assainir"
                }
                button {
                    class: "important-button",
                    r#type: "button",
                    disabled: loading(),
                    onclick: save,
                    "Forcer le changement"
                }
            }
        }
    }
}

async fn copy_to_clipboard(value: &str) -> bool {
    #[cfg(all(target_arch = "wasm32", feature = "web"))]
    {
        let mut eval = document::eval(
            r#"
            const text = await dioxus.recv();
            if (!navigator.clipboard || typeof navigator.clipboard.writeText !== "function") {
                dioxus.send(false);
            } else {
                try {
                    await navigator.clipboard.writeText(text);
                    dioxus.send(true);
                } catch (_) {
                    dioxus.send(false);
                }
            }
            "#,
        );
        if eval.send(value).is_err() {
            return false;
        }
        match eval.recv::<bool>().await {
            Ok(success) => success,
            Err(_) => false,
        }
    }
    #[cfg(not(all(target_arch = "wasm32", feature = "web")))]
    {
        let _ = value;
        false
    }
}

#[cfg(all(target_arch = "wasm32", feature = "web"))]
const TEMPORARY_PASSWORD_MODAL_ACTIVATE_SCRIPT: &str = r#"
(() => {
  const dialog = document.getElementById("temporary-password-dialog");
  if (!dialog) return;
  const backdrop = dialog.parentElement;
  if (!backdrop) return;
  const previous = window.__leaderbouleTemporaryPasswordModal;
  if (previous) {
    document.removeEventListener("keydown", previous.onKeyDown, true);
    for (const entry of previous.inerted) {
      if (!entry.hadInert) entry.element.removeAttribute("inert");
    }
  }
  const previouslyFocused = document.activeElement;
  const inerted = [];
  let current = backdrop;
  while (current && current !== document.body) {
    const parent = current.parentElement;
    if (!parent) break;
    for (const sibling of Array.from(parent.children)) {
      if (sibling === current) continue;
      const hadInert = sibling.hasAttribute("inert");
      if (!hadInert) sibling.setAttribute("inert", "");
      inerted.push({ element: sibling, hadInert });
    }
    current = parent;
  }
  const focusable = () => Array.from(dialog.querySelectorAll(
    'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])'
  )).filter((element) => element.offsetParent !== null || element === document.activeElement);
  const initialFocus = dialog.querySelector("input[readonly]") || focusable()[0] || dialog;
  if (initialFocus && typeof initialFocus.focus === "function") initialFocus.focus();
  const onKeyDown = (event) => {
    if (event.key !== "Tab") return;
    const items = focusable();
    if (items.length === 0) {
      event.preventDefault();
      return;
    }
    const first = items[0];
    const last = items[items.length - 1];
    if (event.shiftKey) {
      if (document.activeElement === first || !dialog.contains(document.activeElement)) {
        event.preventDefault();
        last.focus();
      }
    } else if (document.activeElement === last || !dialog.contains(document.activeElement)) {
      event.preventDefault();
      first.focus();
    }
  };
  document.addEventListener("keydown", onKeyDown, true);
  window.__leaderbouleTemporaryPasswordModal = { previouslyFocused, inerted, onKeyDown };
})();
"#;

#[cfg(all(target_arch = "wasm32", feature = "web"))]
const TEMPORARY_PASSWORD_MODAL_DEACTIVATE_SCRIPT: &str = r#"
(() => {
  const state = window.__leaderbouleTemporaryPasswordModal;
  if (!state) return;
  document.removeEventListener("keydown", state.onKeyDown, true);
  for (const entry of state.inerted) {
    if (!entry.hadInert) entry.element.removeAttribute("inert");
  }
  window.__leaderbouleTemporaryPasswordModal = null;
  const target = state.previouslyFocused;
  if (target && typeof target.focus === "function" && document.contains(target)) {
    target.focus();
  }
})();
"#;

#[component]
fn PasswordResetPanel(
    user: ModerationUserSummary,
    has_password: bool,
    must_change_password: bool,
    is_self: bool,
    refresh: Signal<u64>,
) -> Element {
    let nav = use_navigator();
    let confirm_reset = use_signal(|| false);
    let mut loading = use_signal(|| false);
    let mut feedback = use_signal(|| Option::<FeedbackMessage>::None);
    let mut issued_password = use_signal(|| Option::<String>::None);
    let mut copied = use_signal(|| false);
    let mut copy_failed = use_signal(|| false);
    let user_id = user.id.clone();

    use_effect(move || {
        #[cfg(all(target_arch = "wasm32", feature = "web"))]
        {
            if issued_password().is_some() {
                let _ = document::eval(TEMPORARY_PASSWORD_MODAL_ACTIVATE_SCRIPT);
            } else {
                let _ = document::eval(TEMPORARY_PASSWORD_MODAL_DEACTIVATE_SCRIPT);
            }
        }
    });
    use_drop(|| {
        #[cfg(all(target_arch = "wasm32", feature = "web"))]
        let _ = document::eval(TEMPORARY_PASSWORD_MODAL_DEACTIVATE_SCRIPT);
    });

    let reset = move |_| {
        let user_id = user_id.clone();
        loading.set(true);
        feedback.set(None);
        spawn(async move {
            match moderation::moderation_reset_password(user_id).await {
                Ok(issued) => {
                    issued_password.set(Some(issued.temporary_password));
                    copied.set(false);
                    copy_failed.set(false);
                }
                Err(error) => {
                    redirect_if_login_required(nav, &error);
                    feedback.set(Some(error.into()));
                }
            }
            loading.set(false);
        });
    };

    let copy_password = move |_| {
        if let Some(password) = issued_password() {
            copied.set(false);
            copy_failed.set(false);
            spawn(async move {
                if copy_to_clipboard(&password).await {
                    copied.set(true);
                } else {
                    copy_failed.set(true);
                }
            });
        }
    };

    let acknowledge = move |_| {
        issued_password.set(None);
        copied.set(false);
        copy_failed.set(false);
        if is_self {
            nav.push(Route::Login);
        } else {
            feedback.set(Some(FeedbackMessage::success(
                "Mot de passe temporaire généré. Communiquez-le à l'utilisateur par un canal sûr : il devra le changer à sa prochaine connexion.",
            )));
            refresh += 1;
        }
    };

    let password_state = if !has_password {
        "Non défini"
    } else if must_change_password {
        "Changement requis"
    } else {
        "Défini"
    };

    rsx! {
        section { class: "moderation-panel",
            h2 { "Mot de passe" }
            div { class: "sanction-state",
                span {
                    class: if has_password && !must_change_password { "badge status-active" } else { "badge status-suspended" },
                    "{password_state}"
                }
            }
            p { class: "moderation-hint",
                { if !has_password {
                    "Aucun mot de passe n'est défini : ce compte ne peut pas se connecter. Réinitialisez le mot de passe pour générer un mot de passe temporaire."
                } else if must_change_password {
                    "Un mot de passe temporaire est en attente. L'utilisateur doit le saisir à la connexion pour définir un nouveau mot de passe."
                } else {
                    "Réinitialiser le mot de passe générera un mot de passe temporaire à usage unique. Toutes les sessions de l'utilisateur seront fermées et il devra définir un nouveau mot de passe à la prochaine connexion."
                } }
            }
            if is_self {
                p { class: "moderation-hint",
                    "Vous réinitialisez votre propre mot de passe : votre session sera fermée et vous devrez vous reconnecter avec le mot de passe temporaire."
                }
            }
            Feedback { message: feedback() }
            ConfirmAction {
                armed: confirm_reset,
                label: "Réinitialiser le mot de passe".to_string(),
                confirm_label: "Confirmer la réinitialisation".to_string(),
                class: "important-button warning-button".to_string(),
                confirm_class: "important-button danger-button".to_string(),
                disabled: loading(),
                on_confirm: reset,
            }

            if let Some(password) = issued_password() {
                div { class: "modal-backdrop",
                    div {
                        id: "temporary-password-dialog",
                        class: "modal-dialog",
                        role: "dialog",
                        aria_modal: "true",
                        aria_labelledby: "temporary-password-title",
                        tabindex: "-1",
                        h2 { id: "temporary-password-title", "Mot de passe temporaire" }
                        p { class: "moderation-hint",
                            "Copiez ce mot de passe maintenant : il ne sera plus affiché après la fermeture de cette fenêtre."
                        }
                        div { class: "temporary-password-row",
                            input {
                                class: "important-input temporary-password-input",
                                r#type: "text",
                                readonly: true,
                                value: "{password}",
                                aria_label: "Mot de passe temporaire",
                            }
                            button {
                                class: "important-button",
                                r#type: "button",
                                onclick: copy_password,
                                { if copied() { "Copié" } else { "Copier" } }
                            }
                        }
                        if copy_failed() {
                            Feedback {
                                message: Some(FeedbackMessage::error(
                                    "La copie automatique a échoué. Sélectionnez le mot de passe et copiez-le manuellement.",
                                )),
                            }
                        }
                        if is_self {
                            p { class: "moderation-hint",
                                "Votre session a été fermée. Connectez-vous avec ce mot de passe temporaire pour définir votre nouveau mot de passe."
                            }
                        } else {
                            p { class: "moderation-hint",
                                "Transmettez-le à l'utilisateur par un canal sûr. À sa prochaine connexion, il devra définir un nouveau mot de passe."
                            }
                        }
                        button {
                            class: "important-button",
                            r#type: "button",
                            onclick: acknowledge,
                            { if is_self { "Se reconnecter" } else { "J'ai noté le mot de passe" } }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ActivityTimeline(entries: Vec<ActivityEntry>) -> Element {
    if entries.is_empty() {
        return rsx! {
            Feedback { message: Some(FeedbackMessage::info("Aucune activité enregistrée")) }
        };
    }

    rsx! {
        div { class: "moderation-timeline",
            for entry in entries.iter() {
                div { class: "timeline-entry", key: "{entry.occurred_at}-{entry.label}-{entry.detail}",
                    span { class: "timeline-dot {entry.kind}" }
                    div { class: "timeline-content",
                        span { class: "timeline-label", "{entry.label}" }
                        span { class: "timeline-detail", "{entry.detail}" }
                        span { class: "timeline-date", "{utils::format_date_and_hour(entry.occurred_at)}" }
                    }
                }
            }
        }
    }
}

#[component]
fn GameAdminCard(game: ModerationGameSummary, refresh: Signal<u64>) -> Element {
    let nav = use_navigator();
    let confirm_delete = use_signal(|| false);
    let mut loading = use_signal(|| false);
    let mut feedback = use_signal(|| Option::<FeedbackMessage>::None);
    let game_id = game.id.clone();
    let winning_players = game
        .players
        .iter()
        .filter(|player| player.won)
        .map(|player| GameCardPlayer::new(player.username.clone(), player.elo_change))
        .collect::<Vec<_>>();
    let losing_players = game
        .players
        .iter()
        .filter(|player| !player.won)
        .map(|player| GameCardPlayer::new(player.username.clone(), player.elo_change))
        .collect::<Vec<_>>();
    let recorded_by = game.recorded_by.clone();
    let header_id = short_id(&game.id);
    let edit_route = Route::ModerationGame {
        game_id: game.id.clone(),
    };

    let delete = move |_| {
        let game_id = game_id.clone();
        loading.set(true);
        feedback.set(None);
        spawn(async move {
            match moderation::moderation_delete_game(game_id).await {
                Ok(()) => {
                    feedback.set(Some(FeedbackMessage::success(
                        "Partie supprimée et effets annulés.",
                    )));
                    refresh += 1;
                }
                Err(error) => {
                    redirect_if_login_required(nav, &error);
                    feedback.set(Some(error.into()));
                }
            }
            loading.set(false);
        });
    };

    let actions = rsx! {
        Link {
            class: "important-button",
            to: edit_route,
            "Modifier"
        }
        ConfirmAction {
            armed: confirm_delete,
            label: "Supprimer".to_string(),
            confirm_label: "Confirmer".to_string(),
            class: "important-button warning-button".to_string(),
            confirm_class: "important-button danger-button".to_string(),
            disabled: loading(),
            on_confirm: delete,
        }
    };
    let footer = feedback().map(|message| {
        rsx! {
            Feedback { message: Some(message) }
        }
    });

    rsx! {
        GameCard {
            won_score: game.won_score.max(0) as u64,
            lost_score: game.lost_score.max(0) as u64,
            played_at: game.played_at,
            winning_players,
            losing_players,
            recorded_by: Some(recorded_by),
            header_id: Some(header_id),
            actions: Some(actions),
            footer,
            variant: GameCardVariant::Moderation,
        }
    }
}

/// Liste globale des parties.
#[component]
pub fn ModerationGames() -> Element {
    rsx! { GamesDashboard {} }
}

#[component]
fn GamesDashboard() -> Element {
    let mut current_page = use_signal(|| 0u64);
    let mut refresh = use_signal(|| 0u64);
    let on_search_change = use_callback(move |_: String| current_page.set(0));
    let mut search = use_debounced_search(on_search_change);
    let search_query = search.query();

    rsx! {
        div { class: "moderation-container route-container",
            Link { class: "back-link", to: Route::Moderation {}, "← Retour à la modération" }
            PageHeader {
                title: "Parties".to_string(),
                subtitle: Some(
                    "Recherchez une partie par joueur ou identifiant, puis corrigez-la."
                        .to_string(),
                ),
                actions: Some(rsx! {
                    RefreshButton { onclick: move |_| refresh += 1 }
                }),
            }

            SearchInput {
                class: "moderation-search".to_string(),
                value: search.value(),
                placeholder: "Rechercher un joueur ou une partie...".to_string(),
                aria_label: "Rechercher une partie".to_string(),
                on_input: move |value| search.set_input(value),
                on_clear: move |_| search.clear(),
            }

            SuspenseBoundary {
                fallback: |_| rsx! {
                    Feedback { message: Some(FeedbackMessage::loading("Patience...")) }
                },
                GameList {
                    search_query,
                    current_page,
                    refresh,
                    on_page_change: move |value| current_page.set(value),
                }
            }
        }
    }
}

#[component]
fn GameList(
    search_query: ReadSignal<String>,
    current_page: ReadSignal<u64>,
    refresh: Signal<u64>,
    on_page_change: EventHandler<u64>,
) -> Element {
    let nav = use_navigator();
    let games_resource = use_server_future(move || {
        let _ = refresh();
        let query = search_query();
        let page = current_page();
        async move { moderation::moderation_list_games(query, page).await }
    })?;
    use_effect(move || {
        if let Some(Err(error)) = games_resource() {
            redirect_if_login_required(nav, &error);
        }
    });

    match games_resource() {
        Some(Ok(game_page)) => rsx! {
            p { class: "moderation-count", "{game_page.total} partie(s)" }
            div { class: "moderation-game-list",
                for game in game_page.items.iter() {
                    GameAdminCard { key: "{game.id}", game: game.clone(), refresh }
                }
            }
            if game_page.items.is_empty() {
                Feedback { message: Some(FeedbackMessage::info("Aucune partie trouvée")) }
            }
            if game_page.total > MODERATION_GAME_PAGE_SIZE {
                PageSwitcher {
                    current_page: game_page.page,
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

/// Éditeur d'une partie.
#[component]
pub fn ModerationGamePage(game_id: String) -> Element {
    rsx! { GameEditor { game_id } }
}

#[component]
fn GameEditor(game_id: String) -> Element {
    let nav = use_navigator();
    let id_for_future = game_id.clone();
    let game_resource = use_server_future(move || {
        let id = id_for_future.clone();
        async move { moderation::moderation_get_game(id).await }
    })?;
    use_effect(move || {
        if let Some(Err(error)) = game_resource() {
            redirect_if_login_required(nav, &error);
        }
    });

    match game_resource() {
        Some(Ok(game)) => rsx! {
            GameEditorForm { key: "{game.id}", game }
        },
        Some(Err(error)) if error.is_forbidden() => rsx! {
            PageNotFound { segments: vec![], animated: false }
        },
        Some(Err(error)) => rsx! {
            div { class: "moderation-container route-container",
                Link { class: "back-link", to: Route::ModerationGames {}, "← Retour aux parties" }
                Feedback { message: Some(error.into()) }
            }
        },
        None => rsx! {
            Feedback { message: Some(FeedbackMessage::loading("Chargement de la partie...")) }
        },
    }
}

#[component]
fn GameEditorForm(game: ModerationGameSummary) -> Element {
    let nav = use_navigator();
    let to_team_member = |player: &ModerationGamePlayer| global::UserSearchItem {
        username: player.username.clone(),
        elo: player.elo.max(0) as u64,
    };
    let winning_initial: Vec<global::UserSearchItem> = game
        .players
        .iter()
        .filter(|player| player.won)
        .map(to_team_member)
        .collect();
    let losing_initial: Vec<global::UserSearchItem> = game
        .players
        .iter()
        .filter(|player| !player.won)
        .map(to_team_member)
        .collect();

    let won_score = use_signal(|| game.won_score.max(0) as u64);
    let lost_score = use_signal(|| game.lost_score.max(0) as u64);
    let winning_team = use_signal(move || winning_initial.clone());
    let losing_team = use_signal(move || losing_initial.clone());
    let mut loading = use_signal(|| false);
    let confirm_delete = use_signal(|| false);
    let mut feedback = use_signal(|| Option::<FeedbackMessage>::None);
    let game_id = game.id.clone();

    let save = {
        let game_id = game_id.clone();
        move |_| {
            let won = won_score();
            let lost = lost_score();
            if won > 13 || lost > 13 {
                feedback.set(Some(FeedbackMessage::error("Le score maximum est de 13.")));
                return;
            }
            if won <= lost {
                feedback.set(Some(FeedbackMessage::error(
                    "Le score gagnant doit être strictement supérieur au score perdant.",
                )));
                return;
            }
            if won < 3 {
                feedback.set(Some(FeedbackMessage::error(
                    "Le score gagnant doit être au moins 3.",
                )));
                return;
            }
            let winning = winning_team();
            let losing = losing_team();
            if winning.is_empty() || losing.is_empty() {
                feedback.set(Some(FeedbackMessage::error(
                    "Les deux équipes doivent contenir au moins un joueur.",
                )));
                return;
            }

            let input = GameEditInput {
                game_id: game_id.clone(),
                won_score: won,
                lost_score: lost,
                winning_team: winning.into_iter().map(|member| member.username).collect(),
                losing_team: losing.into_iter().map(|member| member.username).collect(),
            };
            loading.set(true);
            feedback.set(None);
            spawn(async move {
                match moderation::moderation_update_game(input).await {
                    Ok(()) => {
                        nav.push(Route::ModerationGames);
                    }
                    Err(error) => {
                        redirect_if_login_required(nav, &error);
                        feedback.set(Some(error.into()));
                    }
                }
                loading.set(false);
            });
        }
    };

    let delete = {
        let game_id = game_id.clone();
        move |_| {
            let game_id = game_id.clone();
            loading.set(true);
            feedback.set(None);
            spawn(async move {
                match moderation::moderation_delete_game(game_id).await {
                    Ok(()) => {
                        nav.push(Route::ModerationGames);
                    }
                    Err(error) => {
                        redirect_if_login_required(nav, &error);
                        feedback.set(Some(error.into()));
                    }
                }
                loading.set(false);
            });
        }
    };

    rsx! {
        div { class: "moderation-container route-container",
            Link { class: "back-link", to: Route::ModerationGames {}, "← Retour aux parties" }
            PageHeader {
                title: "Éditer la partie".to_string(),
                subtitle: Some(format!(
                    "Partie #{} · enregistrée le {}",
                    short_id(&game.id),
                    utils::format_date_and_hour(game.played_at)
                )),
            }

            div { class: "moderation-warning",
                "Modifier cette partie annule d'abord son ancien Elo pour tous les joueurs, puis applique le nouveau calcul. Les stats gagnées/perdues sont recalculées."
            }

            div { class: "team-entry-container",
                TeamEntry {
                    title: "Équipe Gagnante".to_string(),
                    score: won_score,
                    members: winning_team,
                    other_members: Some(losing_team),
                }
                TeamEntry {
                    title: "Équipe Perdante".to_string(),
                    score: lost_score,
                    members: losing_team,
                    other_members: Some(winning_team),
                }
            }

            Feedback { message: feedback() }

            div { class: "moderation-button-row",
                button {
                    class: "important-button",
                    r#type: "button",
                    disabled: loading(),
                    onclick: save,
                    "Enregistrer la partie"
                }
                ConfirmAction {
                    armed: confirm_delete,
                    label: "Supprimer la partie".to_string(),
                    confirm_label: "Confirmer la suppression".to_string(),
                    class: "important-button warning-button".to_string(),
                    confirm_class: "important-button danger-button".to_string(),
                    disabled: loading(),
                    on_confirm: delete,
                }
            }
        }
    }
}
