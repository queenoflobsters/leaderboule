use dioxus::server::ServerFnError;
use sea_orm::{EntityTrait, QueryOrder, QuerySelect};

use crate::{
    api::moderation::AuditEntry,
    server::{
        db,
        entities::{audit_log, user},
    },
};

use super::audit_label;

/// Dernières actions de modération, pour le tableau de bord.
pub async fn recent_audit(
    _actor: &user::Model,
    page: u64,
) -> Result<Vec<AuditEntry>, ServerFnError> {
    db::validate_page(page)?;
    let logs = audit_log::Entity::find()
        .order_by_desc(audit_log::Column::CreatedAt)
        .offset(page.saturating_mul(20))
        .limit(20)
        .all(db::get().await?)
        .await
        .map_err(db::db_err)?;

    Ok(logs
        .into_iter()
        .map(|log| AuditEntry {
            id: log.id.to_string(),
            actor_username: log.actor_username,
            action: audit_label(&log.action).to_string(),
            details: log.details,
            target_username: log.target_username,
            target_game_id: log.target_game_id.map(|id| id.to_string()),
            created_at: log.created_at.max(0) as u64,
        })
        .collect())
}
