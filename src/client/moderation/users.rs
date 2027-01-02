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
            page_switcher::{should_show_switcher, PageSwitcher},
            refresh_button::RefreshButton,
            search_input::SearchInput,
            stat_tile::{StatAccent, StatIcon, StatTile, StatVariant},
            user_badges::{EnvAdminBadge, RoleBadge, StatusBadge},
            user_card::UserCard,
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
        div { class: "moderation-container moderation-users-page route-container",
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
                    placeholder: "Rechercher par nom ou e-mail...".to_string(),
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
        Some(Ok(user_page)) => {
            let total = user_page.total;
            let items = user_page.items;
            let is_empty = items.is_empty();
            rsx! {
                p { class: "moderation-count", "{total} compte(s)" }
                div { class: "moderation-user-list",
                    for user in items {
                        {
                            let ModerationUserSummary {
                                id,
                                username,
                                email,
                                role,
                                status,
                                elo,
                                games_played,
                                games_won,
                                games_lost,
                                win_ratio,
                                rank,
                                member_since,
                                is_env_admin,
                                ..
                            } = user;
                            let member_since = utils::format_date(member_since);
                            rsx! {
                                Link {
                                    key: "{id}",
                                    class: "user-card-link",
                                    to: Route::ModerationUser { user_id: id.clone() },
                                    UserCard {
                                        username,
                                        elo,
                                        badges: rsx! {
                                            RoleBadge { role }
                                            StatusBadge { status }
                                            if is_env_admin {
                                                EnvAdminBadge {}
                                            }
                                        },
                                        meta: rsx! {
                                            span { "{email}" }
                                            span { "Membre depuis le {member_since}" }
                                        },
                                        stats: rsx! {
                                            StatTile {
                                                label: "Gagnées".to_string(),
                                                value: games_won.to_string(),
                                                icon: Some(StatIcon::GamesWon),
                                                accent: StatAccent::GamesWon,
                                                variant: StatVariant::Compact,
                                            }
                                            StatTile {
                                                label: "Perdues".to_string(),
                                                value: games_lost.to_string(),
                                                icon: Some(StatIcon::GamesLost),
                                                accent: StatAccent::GamesLost,
                                                variant: StatVariant::Compact,
                                            }
                                            StatTile {
                                                label: "Parties jouées".to_string(),
                                                value: games_played.to_string(),
                                                icon: Some(StatIcon::GamesPlayed),
                                                accent: StatAccent::GamesPlayed,
                                                variant: StatVariant::Compact,
                                            }
                                            StatTile {
                                                label: "Ratio de victoires".to_string(),
                                                value: format!("{:.1}", win_ratio),
                                                icon: Some(StatIcon::WinRatio),
                                                accent: StatAccent::WinRatioMuted,
                                                variant: StatVariant::Compact,
                                            }
                                        },
                                        rank: rsx! {
                                            StatTile {
                                                label: "Classement".to_string(),
                                                value: rank.unwrap_or(0).to_string(),
                                                icon: Some(StatIcon::Rank),
                                                accent: StatAccent::RankMuted,
                                                variant: StatVariant::Compact,
                                            }
                                        },
                                    }
                                }
                            }
                        }
                    }
                }
                if is_empty {
                    Feedback { message: Some(FeedbackMessage::info("Aucun utilisateur trouvé")) }
                }
                if should_show_switcher(current_page(), total, MODERATION_USER_PAGE_SIZE) {
                    PageSwitcher {
                        current_page: current_page(),
                        total,
                        page_size: MODERATION_USER_PAGE_SIZE,
                        current_page_change: move |value| on_page_change.call(value),
                    }
                }
            }
        }
        Some(Err(error)) => rsx! {
            Feedback { message: Some(error.into()) }
        },
        None => rsx! {
            Feedback { message: Some(FeedbackMessage::loading("Chargement...")) }
        },
    }
}

#[component]
fn GameVisibilityPanel(user: ModerationUserSummary, mut refresh: Signal<u64>) -> Element {
    let nav = use_navigator();
    let mut loading = use_signal(|| false);
    let mut feedback = use_signal(|| Option::<FeedbackMessage>::None);
    let mut visible = use_signal(|| user.show_game_history);
    let user_id = user.id.clone();

    use_effect(use_reactive(
        (&user.show_game_history,),
        move |(show_game_history,)| {
            if !*loading.peek() {
                visible.set(show_game_history);
            }
        },
    ));

    rsx! {
        section { class: "moderation-panel", aria_labelledby: "game-visibility-title",
            h2 { id: "game-visibility-title", "Visibilité des parties" }
            p { class: "moderation-hint",
                if visible() {
                    "Les autres joueurs peuvent voir l'historique des parties de ce joueur."
                } else {
                    "L'historique de ce joueur est masqué pour les autres joueurs ; il voit toujours ses propres parties."
                }
            }
            Feedback { message: feedback() }
            if loading() {
                span { class: "sr-only", role: "status", aria_live: "polite", "Enregistrement..." }
            }
            button {
                class: "important-button",
                r#type: "button",
                role: "switch",
                aria_labelledby: "game-visibility-title",
                aria_checked: visible(),
                aria_busy: loading(),
                disabled: loading(),
                onclick: move |_| {
                    if *loading.peek() {
                        return;
                    }
                    loading.set(true);
                    feedback.set(None);
                    let user_id = user_id.clone();
                    let next = !visible();
                    spawn(async move {
                        match moderation::moderation_set_game_history_visibility(user_id, next)
                            .await
                        {
                            Ok(()) => {
                                visible.set(next);
                                feedback.set(Some(FeedbackMessage::success(
                                    "Visibilité des parties mise à jour.",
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
                },
                if loading() {
                    "Enregistrement..."
                } else if visible() {
                    "Masquer les parties"
                } else {
                    "Rendre les parties visibles"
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
        Some(Ok(detail)) if detail.user.id.eq_ignore_ascii_case(&expected_user_id) => {
            let user = detail.user;
            let moderated_by = detail.moderated_by;
            let activity = detail.activity;
            let games = detail.games;
            let has_password = detail.has_password;
            let must_change_password = detail.must_change_password;
            let is_self = detail.is_self;
            let games_empty = games.is_empty();
            rsx! {
                div { class: "moderation-container moderation-detail route-container",
                    Link { class: "back-link", to: Route::ModerationUsers {}, "← Retour aux utilisateurs" }

                    header { class: "moderation-detail-header",
                        div { class: "moderation-identity",
                            h1 { "{user.username}" }
                            div { class: "moderation-badges",
                                RoleBadge { role: user.role }
                                StatusBadge { status: user.status }
                                if user.is_env_admin {
                                    EnvAdminBadge {}
                                }
                            }
                            p { class: "moderation-email", "{user.email}" }
                            p { class: "moderation-meta",
                                "Membre depuis le {utils::format_date(user.member_since)}"
                            }
                            if let Some(actor) = &moderated_by {
                                p { class: "moderation-meta", "Dernière modération par {actor}" }
                            }
                        }
                        div { class: "moderation-detail-stats",
                            StatTile {
                                label: "Elo".to_string(),
                                value: user.elo.to_string(),
                                variant: StatVariant::Stacked,
                            }
                            StatTile {
                                label: "Record".to_string(),
                                value: user.best_elo.to_string(),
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
                            StatTile {
                                label: "Défaites".to_string(),
                                value: user.games_lost.to_string(),
                                variant: StatVariant::Stacked,
                            }
                            StatTile {
                                label: "Ratio de victoires".to_string(),
                                value: format!("{:.1}%", user.win_ratio),
                                variant: StatVariant::Stacked,
                            }
                        }
                    }

                    div { class: "moderation-grid",
                        SanctionPanel {
                            key: "sanction-{user.id}",
                            user: user.clone(),
                            refresh,
                        }
                        RolePanel {
                            key: "role-{user.id}",
                            user: user.clone(),
                            refresh,
                        }
                        StatsEditor {
                            key: "stats-{user.id}",
                            user: user.clone(),
                            refresh,
                        }
                        UsernameEditor {
                            key: "username-{user.id}",
                            user: user.clone(),
                            refresh,
                        }
                        PasswordResetPanel {
                            key: "password-{user.id}",
                            user: user.clone(),
                            has_password,
                            must_change_password,
                            is_self,
                            refresh,
                        }
                        GameVisibilityPanel {
                            key: "game-visibility-{user.id}",
                            user: user.clone(),
                            refresh,
                        }
                    }

                    section { class: "moderation-panel",
                        h2 { "Historique d'activité" }
                        ActivityTimeline { entries: activity }
                    }

                    section { class: "moderation-panel",
                        div { class: "moderation-panel-heading",
                            h2 { "Parties récentes" }
                            Link { class: "important-button", to: Route::ModerationGames {}, "Toutes les parties" }
                        }
                        if games_empty {
                            Feedback { message: Some(FeedbackMessage::info("Aucune partie")) }
                        } else {
                            div { class: "moderation-game-list",
                                for game in games {
                                    GameAdminCard { key: "{game.id}", game, refresh }
                                }
                            }
                        }
                    }
                }
            }
        }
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
