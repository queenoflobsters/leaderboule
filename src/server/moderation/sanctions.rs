use sea_orm::{
    sea_query::LockType, ActiveModelTrait, ColumnTrait, DatabaseConnection, DatabaseTransaction,
    EntityTrait, QueryFilter, QuerySelect, Set, TransactionTrait,
};
use uuid::Uuid;

use crate::{
    api::{
        error::AppError,
        moderation::SanctionInput,
        types::{SanctionKind, UserRole, UserStatus},
    },
    server::{
        access, audit, config, db,
        entities::{session, user},
        utils,
    },
};

use super::{finish_transaction, forbidden, invalid_user_id, not_found, validation};

/// Promeut ou rétrograde un utilisateur.
pub async fn set_role(
    actor: &user::Model,
    user_id: String,
    role: UserRole,
) -> Result<(), AppError> {
    let db = db::get().await?;
    set_role_with_db(db, actor, user_id, role, config::admin_emails()).await
}

pub(crate) async fn set_role_with_db(
    db: &DatabaseConnection,
    actor: &user::Model,
    user_id: String,
    role: UserRole,
    admin_emails: Option<&config::AdminEmailsConfig>,
) -> Result<(), AppError> {
    let Ok(user_id) = Uuid::parse_str(&user_id) else {
        return Err(invalid_user_id());
    };

    let transaction = db.begin().await.map_err(db::db_err)?;
    let outcome = set_role_in_tx(&transaction, actor, user_id, role, admin_emails).await;
    finish_transaction("moderation::set_role", transaction, outcome).await
}

async fn set_role_in_tx(
    transaction: &DatabaseTransaction,
    actor: &user::Model,
    user_id: Uuid,
    role: UserRole,
    admin_emails: Option<&config::AdminEmailsConfig>,
) -> Result<(), AppError> {
    let Some(target) = user::Entity::find_by_id(user_id)
        .lock(LockType::NoKeyUpdate)
        .one(transaction)
        .await
        .map_err(db::db_err)?
    else {
        return Err(not_found("Utilisateur introuvable"));
    };

    if target.id == actor.id && role == UserRole::User {
        return Err(forbidden(
            "Vous ne pouvez pas retirer votre propre rôle administrateur",
        ));
    }

    if access::is_env_admin_with(admin_emails, &target.email) {
        if role != UserRole::Admin {
            return Err(forbidden(
                "Cet utilisateur est administrateur via ADMIN_EMAILS et ne peut pas être rétrogradé",
            ));
        }
        // Ne jamais persister un admin d'environnement dans `users.role`.
        return Ok(());
    }

    if target.role == role {
        return Ok(());
    }

    user::ActiveModel {
        id: Set(user_id),
        role: Set(role),
        ..Default::default()
    }
    .update(transaction)
    .await
    .map_err(db::db_err)?;

    audit::record_audit(
        transaction,
        actor,
        "set_role",
        Some(user_id),
        Some(target.username),
        None,
        format!("Rôle {} → {}", target.role.label_fr(), role.label_fr()),
    )
    .await?;

    Ok(())
}

/// Applique une suspension ou un bannissement.
pub async fn apply_sanction(
    actor: &user::Model,
    user_id: String,
    sanction: SanctionInput,
) -> Result<(), AppError> {
    let db = db::get().await?;
    apply_sanction_with_db(db, actor, user_id, sanction, config::admin_emails()).await
}

pub(crate) async fn apply_sanction_with_db(
    db: &DatabaseConnection,
    actor: &user::Model,
    user_id: String,
    sanction: SanctionInput,
    admin_emails: Option<&config::AdminEmailsConfig>,
) -> Result<(), AppError> {
    let Ok(user_id) = Uuid::parse_str(&user_id) else {
        return Err(invalid_user_id());
    };
    let reason = sanction.reason.trim().to_string();

    if reason.chars().count() < 3 {
        return Err(validation("Le motif doit contenir au moins 3 caractères"));
    }
    if reason.chars().count() > 500 {
        return Err(validation("Le motif est trop long"));
    }

    let transaction = db.begin().await.map_err(db::db_err)?;
    let outcome =
        apply_sanction_in_tx(&transaction, actor, user_id, sanction, reason, admin_emails).await;
    finish_transaction("moderation::apply_sanction", transaction, outcome).await
}

async fn apply_sanction_in_tx(
    transaction: &DatabaseTransaction,
    actor: &user::Model,
    user_id: Uuid,
    sanction: SanctionInput,
    reason: String,
    admin_emails: Option<&config::AdminEmailsConfig>,
) -> Result<(), AppError> {
    let Some(target) = user::Entity::find_by_id(user_id)
        .lock(LockType::NoKeyUpdate)
        .one(transaction)
        .await
        .map_err(db::db_err)?
    else {
        return Err(not_found("Utilisateur introuvable"));
    };

    if target.id == actor.id {
        return Err(forbidden("Vous ne pouvez pas vous sanctionner vous-même"));
    }
    if access::is_env_admin_with(admin_emails, &target.email) || target.role == UserRole::Admin {
        return Err(forbidden(
            "Retirez d'abord le rôle administrateur avant de sanctionner ce compte",
        ));
    }

    let now = utils::current_time_secs() as i64;
    let (status, suspended_until, details) = match sanction.kind {
        SanctionKind::Ban => (
            UserStatus::Banned,
            None,
            format!("Bannissement définitif. Motif : {reason}"),
        ),
        SanctionKind::Suspend => {
            let duration = match sanction.duration_hours {
                Some(hours) if hours > 0 && hours <= 24 * 365 * 10 => Some(hours),
                Some(_) => return Err(validation("Durée de suspension invalide")),
                None => None,
            };
            let until = duration.map(|hours| now + hours as i64 * 3600);
            let human_duration = duration
                .map(|hours| format!("{hours} h"))
                .unwrap_or_else(|| "durée indéterminée".to_string());
            (
                UserStatus::Suspended,
                until,
                format!("Suspension ({human_duration}). Motif : {reason}"),
            )
        }
    };

    user::ActiveModel {
        id: Set(user_id),
        status: Set(status),
        suspended_until: Set(suspended_until),
        status_reason: Set(Some(reason)),
        moderated_at: Set(Some(now)),
        moderated_by: Set(Some(actor.id)),
        ..Default::default()
    }
    .update(transaction)
    .await
    .map_err(db::db_err)?;

    // Une sanction doit couper les sessions ouvertes immédiatement.
    session::Entity::delete_many()
        .filter(session::Column::UserId.eq(user_id))
        .exec(transaction)
        .await
        .map_err(db::db_err)?;

    audit::record_audit(
        transaction,
        actor,
        match sanction.kind {
            SanctionKind::Suspend => "suspend",
            SanctionKind::Ban => "ban",
        },
        Some(user_id),
        Some(target.username),
        None,
        details,
    )
    .await?;

    Ok(())
}

/// Lève une suspension ou un bannissement.
pub async fn lift_sanction(actor: &user::Model, user_id: String) -> Result<(), AppError> {
    let Ok(user_id) = Uuid::parse_str(&user_id) else {
        return Err(invalid_user_id());
    };

    let db = db::get().await?;
    let transaction = db.begin().await.map_err(db::db_err)?;
    let outcome = lift_sanction_in_tx(&transaction, actor, user_id).await;
    finish_transaction("moderation::lift_sanction", transaction, outcome).await
}

async fn lift_sanction_in_tx(
    transaction: &DatabaseTransaction,
    actor: &user::Model,
    user_id: Uuid,
) -> Result<(), AppError> {
    let Some(target) = user::Entity::find_by_id(user_id)
        .one(transaction)
        .await
        .map_err(db::db_err)?
    else {
        return Err(not_found("Utilisateur introuvable"));
    };

    if target.status == UserStatus::Active {
        return Ok(());
    }

    let now = utils::current_time_secs() as i64;
    user::ActiveModel {
        id: Set(user_id),
        status: Set(UserStatus::Active),
        suspended_until: Set(None),
        status_reason: Set(None),
        moderated_at: Set(Some(now)),
        moderated_by: Set(Some(actor.id)),
        ..Default::default()
    }
    .update(transaction)
    .await
    .map_err(db::db_err)?;

    audit::record_audit(
        transaction,
        actor,
        "lift_sanction",
        Some(user_id),
        Some(target.username),
        None,
        "Sanction levée, compte réactivé".to_string(),
    )
    .await?;

    Ok(())
}
