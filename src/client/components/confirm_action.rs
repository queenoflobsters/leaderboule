//! Confirmation d'une action destructive avec annulation et expiration.

use std::rc::Rc;

use dioxus::{core::Task, prelude::*};

/// Délai avant que la confirmation armée ne retombe d'elle-même.
pub const CONFIRM_TIMEOUT_MS: u32 = 5000;

/// Événement de la machine à états de confirmation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConfirmEvent {
    Arm,
    Cancel,
    Confirm,
    Timeout,
}

/// Élément qui doit recevoir le focus après une transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FocusTarget {
    Arm,
    Confirm,
}

/// Effets d'une transition de l'état de confirmation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ConfirmTransition {
    armed: bool,
    cancel_timeout: bool,
    start_timeout: bool,
    confirm: bool,
    focus: Option<FocusTarget>,
}

fn transition(armed: bool, event: ConfirmEvent) -> ConfirmTransition {
    match event {
        ConfirmEvent::Arm => ConfirmTransition {
            armed: true,
            cancel_timeout: true,
            start_timeout: true,
            confirm: false,
            focus: Some(FocusTarget::Confirm),
        },
        ConfirmEvent::Cancel if armed => ConfirmTransition {
            armed: false,
            cancel_timeout: true,
            start_timeout: false,
            confirm: false,
            focus: Some(FocusTarget::Arm),
        },
        ConfirmEvent::Confirm if armed => ConfirmTransition {
            armed: false,
            cancel_timeout: true,
            start_timeout: false,
            confirm: true,
            focus: None,
        },
        ConfirmEvent::Timeout if armed => ConfirmTransition {
            armed: false,
            cancel_timeout: false,
            start_timeout: false,
            confirm: false,
            focus: Some(FocusTarget::Arm),
        },
        ConfirmEvent::Cancel | ConfirmEvent::Confirm | ConfirmEvent::Timeout => ConfirmTransition {
            armed: false,
            cancel_timeout: false,
            start_timeout: false,
            confirm: false,
            focus: None,
        },
    }
}

fn apply_transition(
    outcome: ConfirmTransition,
    mut armed: Signal<bool>,
    mut focus_request: Signal<Option<FocusTarget>>,
) {
    armed.set(outcome.armed);
    if let Some(target) = outcome.focus {
        focus_request.set(Some(target));
    }
}

fn cancel_pending_task(mut task: Signal<Option<Task>>) {
    if let Some(task) = task.take() {
        task.cancel();
    }
}

fn focus_mounted(data: Rc<MountedData>) {
    #[cfg(target_arch = "wasm32")]
    {
        spawn(async move {
            let _ = data.set_focus(true).await;
        });
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = data;
    }
}

#[cfg(target_arch = "wasm32")]
fn should_restore_focus(data: &MountedData) -> bool {
    let Some(document) = web_sys::window().and_then(|window| window.document()) else {
        return true;
    };
    let Some(active) = document.active_element() else {
        return true;
    };
    if active.tag_name().eq_ignore_ascii_case("BODY") || !active.is_connected() {
        return true;
    }
    let Some(arm) = data.downcast::<web_sys::Element>() else {
        return false;
    };
    let Some(group) = arm.closest(".confirm-action").ok().flatten() else {
        return false;
    };
    group.contains(Some(&active))
}

fn restore_focus_mounted(data: Rc<MountedData>) {
    #[cfg(target_arch = "wasm32")]
    {
        if should_restore_focus(&data) {
            focus_mounted(data);
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = data;
    }
}

async fn confirmation_timeout() {
    #[cfg(target_arch = "wasm32")]
    gloo_timers::future::TimeoutFuture::new(CONFIRM_TIMEOUT_MS).await;
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = CONFIRM_TIMEOUT_MS;
        std::future::pending::<()>().await;
    }
}

#[component]
pub fn ConfirmAction(
    armed: Signal<bool>,
    label: String,
    confirm_label: String,
    #[props(default = "Annuler".to_string())] cancel_label: String,
    #[props(default)] disabled: bool,
    on_confirm: EventHandler<()>,
    #[props(default = "important-button warning-button".to_string())] class: String,
    #[props(default = "important-button danger-button".to_string())] confirm_class: String,
) -> Element {
    let mut armed = armed;
    let mut timeout_task = use_signal(|| Option::<Task>::None);
    let mut focus_request = use_signal(|| Option::<FocusTarget>::None);

    let arm = move |_| {
        if disabled {
            return;
        }
        let outcome = transition(armed(), ConfirmEvent::Arm);
        if outcome.cancel_timeout {
            cancel_pending_task(timeout_task);
        }
        let should_start = outcome.start_timeout;
        apply_transition(outcome, armed, focus_request);
        if should_start {
            let task = spawn(async move {
                confirmation_timeout().await;
                let outcome = transition(*armed.peek(), ConfirmEvent::Timeout);
                apply_transition(outcome, armed, focus_request);
            });
            timeout_task.set(Some(task));
        }
    };

    let confirm = move |_| {
        let outcome = transition(armed(), ConfirmEvent::Confirm);
        if outcome.cancel_timeout {
            cancel_pending_task(timeout_task);
        }
        apply_transition(outcome, armed, focus_request);
        if outcome.confirm {
            on_confirm.call(());
        }
    };

    let cancel = move |_| {
        let outcome = transition(armed(), ConfirmEvent::Cancel);
        if outcome.cancel_timeout {
            cancel_pending_task(timeout_task);
        }
        apply_transition(outcome, armed, focus_request);
    };

    let on_arm_mounted = move |event: MountedEvent| {
        let target = *focus_request.peek();
        if target == Some(FocusTarget::Arm) {
            focus_request.set(None);
            restore_focus_mounted(event.data());
        }
    };
    let on_confirm_mounted = move |event: MountedEvent| {
        let target = *focus_request.peek();
        if target == Some(FocusTarget::Confirm) {
            focus_request.set(None);
            focus_mounted(event.data());
        }
    };

    use_drop(move || {
        cancel_pending_task(timeout_task);
        let was_armed = *armed.peek();
        if was_armed {
            armed.set(false);
        }
    });

    if armed() {
        rsx! {
            span {
                class: "confirm-action",
                role: "group",
                aria_label: "Confirmation : {label}",
                aria_live: "polite",
                button {
                    class: confirm_class,
                    r#type: "button",
                    disabled,
                    onmounted: on_confirm_mounted,
                    onclick: confirm,
                    "{confirm_label}"
                }
                button {
                    class: "important-button",
                    r#type: "button",
                    disabled,
                    onclick: cancel,
                    "{cancel_label}"
                }
            }
        }
    } else {
        rsx! {
            span { class: "confirm-action",
                button {
                    class,
                    r#type: "button",
                    disabled,
                    onmounted: on_arm_mounted,
                    onclick: arm,
                    "{label}"
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arm_then_cancel_resets_and_focuses_arm() {
        let armed = transition(false, ConfirmEvent::Arm);
        assert!(armed.armed);
        assert!(armed.cancel_timeout);
        assert!(armed.start_timeout);
        assert!(!armed.confirm);
        assert_eq!(armed.focus, Some(FocusTarget::Confirm));

        let cancelled = transition(armed.armed, ConfirmEvent::Cancel);
        assert!(!cancelled.armed);
        assert!(cancelled.cancel_timeout);
        assert!(!cancelled.start_timeout);
        assert!(!cancelled.confirm);
        assert_eq!(cancelled.focus, Some(FocusTarget::Arm));
    }

    #[test]
    fn arm_then_timeout_disarms_and_focuses_arm() {
        let armed = transition(false, ConfirmEvent::Arm);

        let timed_out = transition(armed.armed, ConfirmEvent::Timeout);
        assert!(!timed_out.armed);
        assert!(!timed_out.cancel_timeout);
        assert!(!timed_out.start_timeout);
        assert!(!timed_out.confirm);
        assert_eq!(timed_out.focus, Some(FocusTarget::Arm));
    }

    #[test]
    fn arm_then_confirm_confirms_and_resets() {
        let armed = transition(false, ConfirmEvent::Arm);

        let confirmed = transition(armed.armed, ConfirmEvent::Confirm);
        assert!(!confirmed.armed);
        assert!(confirmed.cancel_timeout);
        assert!(!confirmed.start_timeout);
        assert!(confirmed.confirm);
        assert_eq!(confirmed.focus, None);
    }

    #[test]
    fn stale_timeout_does_not_refocus_arm() {
        let timed_out = transition(false, ConfirmEvent::Timeout);
        assert!(!timed_out.armed);
        assert_eq!(timed_out.focus, None);
    }
}
