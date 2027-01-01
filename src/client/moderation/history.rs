use dioxus::prelude::*;

use crate::{
    api::{
        moderation::{self, ActivityEntry, MODERATION_AUDIT_PAGE_SIZE},
        utils,
    },
    client::{
        components::{
            feedback::{Feedback, FeedbackMessage},
            page_header::PageHeader,
            page_switcher::{should_show_switcher, PageSwitcher},
            refresh_button::RefreshButton,
        },
        route::Route,
    },
};

use super::redirect_if_login_required;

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

            RecentAudit { refresh }
        }
    }
}

#[component]
fn RecentAudit(refresh: ReadSignal<u64>) -> Element {
    let nav = use_navigator();
    let mut current_page = use_signal(|| 0u64);
    let audit_resource = use_resource(move || {
        let _ = refresh();
        let page = current_page();
        async move { moderation::moderation_recent_audit(page).await }
    });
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
            if should_show_switcher(current_page(), page.total, MODERATION_AUDIT_PAGE_SIZE) {
                PageSwitcher {
                    current_page: current_page(),
                    total: page.total,
                    page_size: MODERATION_AUDIT_PAGE_SIZE,
                    current_page_change: move |value| current_page.set(value),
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

#[component]
pub(super) fn ActivityTimeline(entries: Vec<ActivityEntry>) -> Element {
    if entries.is_empty() {
        return rsx! {
            Feedback { message: Some(FeedbackMessage::info("Aucune activité enregistrée")) }
        };
    }

    rsx! {
        div { class: "moderation-timeline",
            for (index, entry) in entries.iter().enumerate() {
                div { class: "timeline-entry", key: "{entry.occurred_at}-{index}-{entry.label}-{entry.detail}",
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
