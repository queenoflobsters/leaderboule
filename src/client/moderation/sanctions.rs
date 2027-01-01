use dioxus::{prelude::*, router::Navigator};

use crate::{
    api::{
        moderation::{self, ModerationUserSummary, SanctionInput, UserStatsUpdate},
        types::{SanctionKind, UserRole},
        utils,
        validation::sanitize_username,
    },
    client::{
        components::{
            confirm_action::ConfirmAction,
            feedback::{Feedback, FeedbackMessage},
            user_badges::{EnvAdminBadge, RoleBadge, StatusBadge},
        },
        route::Route,
    },
};

use super::redirect_if_login_required;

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
pub(super) fn SanctionPanel(user: ModerationUserSummary, refresh: Signal<u64>) -> Element {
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
            if *loading.peek() {
                return;
            }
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
            if *loading.peek() {
                return;
            }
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
            if *loading.peek() {
                return;
            }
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
pub(super) fn RolePanel(user: ModerationUserSummary, refresh: Signal<u64>) -> Element {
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
pub(super) fn StatsEditor(user: ModerationUserSummary, refresh: Signal<u64>) -> Element {
    let nav = use_navigator();
    let mut elo = use_signal(|| user.elo);
    let mut best_elo = use_signal(|| user.best_elo);
    let mut games_played = use_signal(|| user.games_played);
    let mut games_won = use_signal(|| user.games_won);
    let mut loading = use_signal(|| false);
    let mut feedback = use_signal(|| Option::<FeedbackMessage>::None);
    let user_id = user.id.clone();

    use_effect(use_reactive(
        (
            &user.elo,
            &user.best_elo,
            &user.games_played,
            &user.games_won,
        ),
        move |(elo_value, best_value, played, won)| {
            elo.set(elo_value);
            best_elo.set(best_value);
            games_played.set(played);
            games_won.set(won);
        },
    ));

    let derived_lost = games_played().saturating_sub(games_won()).max(0);
    let derived_ratio = if games_played() > 0 {
        games_won() as f32 * 100.0 / games_played() as f32
    } else {
        0.0
    };

    let save = move |_| {
        if *loading.peek() {
            return;
        }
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
                "Défaites calculées : {derived_lost} · Ratio de victoires : {derived_ratio:.1}%"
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
pub(super) fn UsernameEditor(user: ModerationUserSummary, refresh: Signal<u64>) -> Element {
    let nav = use_navigator();
    let mut value = use_signal(|| user.username.clone());
    let mut loading = use_signal(|| false);
    let mut feedback = use_signal(|| Option::<FeedbackMessage>::None);
    let user_id = user.id.clone();
    let current_username = user.username.clone();

    use_effect(use_reactive((&user.username,), move |(username,)| {
        value.set(username);
    }));

    let sanitized = sanitize_username(&value());
    let show_preview = !sanitized.is_empty() && sanitized != value();

    let sanitize = {
        let sanitized = sanitized.clone();
        move |_| value.set(sanitized.clone())
    };

    let save = move |_| {
        if *loading.peek() {
            return;
        }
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
            div { class: "moderation-field",
                span { "Nom actuel : {current_username}" }
                label { class: "moderation-label", r#for: "moderation-new-username",
                    "Nouveau nom d'utilisateur"
                }
                input {
                    id: "moderation-new-username",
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
        let Some(window) = web_sys::window() else {
            return false;
        };
        let Ok(clipboard) = js_sys::Reflect::get(
            window.navigator().as_ref(),
            &wasm_bindgen::JsValue::from_str("clipboard"),
        ) else {
            return false;
        };
        if clipboard.is_undefined() || clipboard.is_null() {
            return false;
        }
        let Ok(write_text) =
            js_sys::Reflect::get(&clipboard, &wasm_bindgen::JsValue::from_str("writeText"))
        else {
            return false;
        };
        if !write_text.is_function() {
            return false;
        }
        let write_text: &js_sys::Function = wasm_bindgen::JsCast::unchecked_ref(&write_text);
        let Ok(promise) = write_text.call1(&clipboard, &wasm_bindgen::JsValue::from_str(value))
        else {
            return false;
        };
        let Ok(promise) = wasm_bindgen::JsCast::dyn_into::<js_sys::Promise>(promise) else {
            return false;
        };
        wasm_bindgen_futures::JsFuture::from(promise).await.is_ok()
    }
    #[cfg(not(all(target_arch = "wasm32", feature = "web")))]
    {
        let _ = value;
        false
    }
}

/// Gestion directe du dialogue de mot de passe temporaire, compatible avec la
/// CSP : arrière-plan `inert`, piège de focus et restitution du focus.
#[cfg(all(target_arch = "wasm32", feature = "web"))]
mod temporary_password_modal {
    use std::cell::RefCell;
    use std::rc::Rc;

    use wasm_bindgen::prelude::Closure;
    use wasm_bindgen::JsCast;
    use web_sys::{window, Document, Element, HtmlElement, KeyboardEvent, Node};

    pub type ModalState = Rc<RefCell<Option<TemporaryPasswordModal>>>;

    pub struct TemporaryPasswordModal {
        document: Document,
        previously_focused: Option<Element>,
        inerted: Vec<(Element, bool)>,
        on_key_down: Closure<dyn FnMut(KeyboardEvent)>,
    }

    pub fn new_state() -> ModalState {
        Rc::new(RefCell::new(None))
    }

    fn focusable(dialog: &Element) -> Vec<Element> {
        let Ok(nodes) = dialog.query_selector_all(
            "button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex=\"-1\"])",
        ) else {
            return Vec::new();
        };
        let active = window()
            .and_then(|window| window.document())
            .and_then(|document| document.active_element());
        (0..nodes.length())
            .filter_map(|index| nodes.item(index))
            .filter_map(|node| node.dyn_into::<Element>().ok())
            .filter(|element| {
                element
                    .dyn_ref::<HtmlElement>()
                    .is_some_and(|html| html.offset_parent().is_some())
                    || active.as_ref() == Some(element)
            })
            .collect()
    }

    fn focus(element: &Element) {
        if let Some(html) = element.dyn_ref::<HtmlElement>() {
            let _ = html.focus();
        }
    }

    pub fn activate(state: &ModalState) {
        deactivate(state);
        let Some(document) = window().and_then(|window| window.document()) else {
            return;
        };
        let Some(dialog) = document.get_element_by_id("temporary-password-dialog") else {
            return;
        };
        let Some(backdrop) = dialog.parent_element() else {
            return;
        };
        let previously_focused = document.active_element();
        let mut inerted = Vec::new();
        let body = document.body().map(|body| body.unchecked_into::<Element>());
        if let Some(body) = body {
            let mut current = backdrop;
            while current != body {
                let Some(parent) = current.parent_element() else {
                    break;
                };
                let children = parent.children();
                for index in 0..children.length() {
                    let Some(sibling) = children.item(index) else {
                        continue;
                    };
                    if sibling == current {
                        continue;
                    }
                    let had_inert = sibling.has_attribute("inert");
                    if !had_inert {
                        let _ = sibling.set_attribute("inert", "");
                    }
                    inerted.push((sibling, had_inert));
                }
                current = parent;
            }
        }
        let initial = dialog
            .query_selector("input[readonly]")
            .ok()
            .flatten()
            .or_else(|| focusable(&dialog).into_iter().next())
            .unwrap_or_else(|| dialog.clone());
        focus(&initial);
        let dialog_for_keys = dialog.clone();
        let on_key_down = Closure::<dyn FnMut(KeyboardEvent)>::new(move |event: KeyboardEvent| {
            if event.key() != "Tab" {
                return;
            }
            let items = focusable(&dialog_for_keys);
            let Some(first) = items.first() else {
                event.prevent_default();
                return;
            };
            let last = items.last().unwrap_or(first);
            let active = window()
                .and_then(|window| window.document())
                .and_then(|document| document.active_element());
            let inside = active.as_ref().is_some_and(|active| {
                Node::contains(
                    dialog_for_keys.unchecked_ref::<Node>(),
                    Some(active.unchecked_ref::<Node>()),
                )
            });
            if event.shift_key() {
                if active.as_ref() == Some(first) || !inside {
                    event.prevent_default();
                    focus(last);
                }
            } else if active.as_ref() == Some(last) || !inside {
                event.prevent_default();
                focus(first);
            }
        });
        let listener: &js_sys::Function = on_key_down.as_ref().unchecked_ref();
        let _ = document.add_event_listener_with_callback_and_bool("keydown", listener, true);
        *state.borrow_mut() = Some(TemporaryPasswordModal {
            document,
            previously_focused,
            inerted,
            on_key_down,
        });
    }

    pub fn deactivate(state: &ModalState) {
        let Some(modal) = state.borrow_mut().take() else {
            return;
        };
        let listener: &js_sys::Function = modal.on_key_down.as_ref().unchecked_ref();
        let _ = modal
            .document
            .remove_event_listener_with_callback_and_bool("keydown", listener, true);
        for (element, had_inert) in modal.inerted {
            if !had_inert {
                let _ = element.remove_attribute("inert");
            }
        }
        if let Some(target) = modal.previously_focused {
            if target.unchecked_ref::<Node>().is_connected() {
                focus(&target);
            }
        }
    }
}

#[component]
pub(super) fn PasswordResetPanel(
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

    #[cfg(all(target_arch = "wasm32", feature = "web"))]
    let modal_state = use_hook(temporary_password_modal::new_state);
    #[cfg(all(target_arch = "wasm32", feature = "web"))]
    let modal_state_for_effect = modal_state.clone();
    use_effect(move || {
        #[cfg(all(target_arch = "wasm32", feature = "web"))]
        {
            if issued_password().is_some() {
                temporary_password_modal::activate(&modal_state_for_effect);
            } else {
                temporary_password_modal::deactivate(&modal_state_for_effect);
            }
        }
    });
    use_drop(move || {
        #[cfg(all(target_arch = "wasm32", feature = "web"))]
        temporary_password_modal::deactivate(&modal_state);
    });

    let reset = move |_| {
        if *loading.peek() {
            return;
        }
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
            nav.replace(Route::Login);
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
