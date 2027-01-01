//! Badges de rôle, de statut et d'administrateur d'environnement.

use dioxus::prelude::*;

use crate::api::types::{UserRole, UserStatus};

#[component]
pub fn RoleBadge(role: UserRole) -> Element {
    let class = match role {
        UserRole::Admin => "badge role-admin",
        UserRole::User => "badge role-user",
    };
    rsx! {
        span { class, "{role.label_fr()}" }
    }
}

#[component]
pub fn StatusBadge(status: UserStatus) -> Element {
    let class = match status {
        UserStatus::Active => "badge status-active",
        UserStatus::Suspended => "badge status-suspended",
        UserStatus::Banned => "badge status-banned",
    };
    rsx! {
        span { class, "{status.label_fr()}" }
    }
}

#[component]
pub fn EnvAdminBadge() -> Element {
    rsx! {
        span {
            class: "badge env-admin",
            title: "Administrateur via la variable ADMIN_EMAILS",
            aria_label: "Administrateur via la variable ADMIN_EMAILS",
            "Admin .env"
        }
    }
}
