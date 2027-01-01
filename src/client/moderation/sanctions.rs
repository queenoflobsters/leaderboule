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
