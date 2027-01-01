use dioxus::server::ServerFnError;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, Set,
    TransactionTrait,
};
use uuid::Uuid;

use crate::{
    api::{
        moderation::SanctionInput,
        types::{SanctionKind, UserRole, UserStatus},
    },
    server::{
        access, audit, config, db,
        entities::{session, user},
        utils,
    },
};

/// Promeut ou rétrograde un utilisateur.
pub async fn set_role(
    actor: &user::Model,
    user_id: String,
    role: UserRole,
) -> Result<Result<(), String>, ServerFnError> {
    let db = db::get().await?;
    set_role_with_db(db, actor, user_id, role, config::admin_emails()).await
}

pub(crate) async fn set_role_with_db(
    db: &DatabaseConnection,
    actor: &user::Model,
    user_id: String,
    role: UserRole,
    admin_emails: Option<&config::AdminEmailsConfig>,
) -> Result<Result<(), String>, ServerFnError> {
    let Ok(user_id) = Uuid::parse_str(&user_id) else {
        return Ok(Err("Identifiant utilisateur invalide".to_string()));
    };

    let transaction = db.begin().await.map_err(db::db_err)?;

    let Some(target) = user::Entity::find_by_id(user_id)
        .one(&transaction)
        .await
        .map_err(db::db_err)?
    else {
        return Ok(Err("Utilisateur introuvable".to_string()));
    };

    if target.id == actor.id && role == UserRole::User {
        return Ok(Err(
            "Vous ne pouvez pas retirer votre propre rôle administrateur".to_string(),
        ));
    }

    if access::is_env_admin_with(admin_emails, &target.email) {
        if role != UserRole::Admin {
            return Ok(Err(
                "Cet utilisateur est administrateur via ADMIN_EMAILS et ne peut pas être rétrogradé"
                    .to_string(),
            ));
        }
        // Ne jamais persister un admin d'environnement dans `users.role`.
        return Ok(Ok(()));
    }

    if target.role == role {
        return Ok(Ok(()));
    }

    user::ActiveModel {
        id: Set(user_id),
        role: Set(role),
        ..Default::default()
    }
    .update(&transaction)
    .await
    .map_err(db::db_err)?;

    audit::record_audit(
        &transaction,
        actor,
        "set_role",
        Some(user_id),
        Some(target.username),
        None,
        format!("Rôle {} → {}", target.role.label_fr(), role.label_fr()),
    )
    .await?;

    transaction.commit().await.map_err(db::db_err)?;
    Ok(Ok(()))
}

/// Applique une suspension ou un bannissement.
pub async fn apply_sanction(
    actor: &user::Model,
    user_id: String,
    sanction: SanctionInput,
) -> Result<Result<(), String>, ServerFnError> {
    let db = db::get().await?;
    apply_sanction_with_db(db, actor, user_id, sanction, config::admin_emails()).await
}

pub(crate) async fn apply_sanction_with_db(
    db: &DatabaseConnection,
    actor: &user::Model,
    user_id: String,
    sanction: SanctionInput,
    admin_emails: Option<&config::AdminEmailsConfig>,
) -> Result<Result<(), String>, ServerFnError> {
    let Ok(user_id) = Uuid::parse_str(&user_id) else {
        return Ok(Err("Identifiant utilisateur invalide".to_string()));
    };
    let kind = sanction.kind;
    let reason = sanction.reason.trim().to_string();

    if reason.chars().count() < 3 {
        return Ok(Err(
            "Le motif doit contenir au moins 3 caractères".to_string()
        ));
    }
    if reason.chars().count() > 500 {
        return Ok(Err("Le motif est trop long".to_string()));
    }

    let transaction = db.begin().await.map_err(db::db_err)?;

    let Some(target) = user::Entity::find_by_id(user_id)
        .one(&transaction)
        .await
        .map_err(db::db_err)?
    else {
        return Ok(Err("Utilisateur introuvable".to_string()));
    };

    if target.id == actor.id {
        return Ok(Err(
            "Vous ne pouvez pas vous sanctionner vous-même".to_string()
        ));
    }
    if access::is_env_admin_with(admin_emails, &target.email) || target.role == UserRole::Admin {
        return Ok(Err(
            "Retirez d'abord le rôle administrateur avant de sanctionner ce compte".to_string(),
        ));
    }

    let now = utils::current_time_secs() as i64;
    let (status, suspended_until, details) = match kind {
        SanctionKind::Ban => (
            UserStatus::Banned,
            None,
            format!("Bannissement définitif. Motif : {reason}"),
        ),
        SanctionKind::Suspend => {
            let duration = match sanction.duration_hours {
                Some(hours) if hours > 0 && hours <= 24 * 365 * 10 => Some(hours),
                Some(_) => return Ok(Err("Durée de suspension invalide".to_string())),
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
    .update(&transaction)
    .await
    .map_err(db::db_err)?;

    // Une sanction doit couper les sessions ouvertes immédiatement.
    session::Entity::delete_many()
        .filter(session::Column::UserId.eq(user_id))
        .exec(&transaction)
        .await
        .map_err(db::db_err)?;

    audit::record_audit(
        &transaction,
        actor,
        match kind {
            SanctionKind::Suspend => "suspend",
            SanctionKind::Ban => "ban",
        },
        Some(user_id),
        Some(target.username),
        None,
        details,
    )
    .await?;

    transaction.commit().await.map_err(db::db_err)?;
    Ok(Ok(()))
}

/// Lève une suspension ou un bannissement.
pub async fn lift_sanction(
    actor: &user::Model,
    user_id: String,
) -> Result<Result<(), String>, ServerFnError> {
    let Ok(user_id) = Uuid::parse_str(&user_id) else {
        return Ok(Err("Identifiant utilisateur invalide".to_string()));
    };

    let db = db::get().await?;
    let transaction = db.begin().await.map_err(db::db_err)?;

    let Some(target) = user::Entity::find_by_id(user_id)
        .one(&transaction)
        .await
        .map_err(db::db_err)?
    else {
        return Ok(Err("Utilisateur introuvable".to_string()));
    };

    if target.status == UserStatus::Active {
        return Ok(Ok(()));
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
    .update(&transaction)
    .await
    .map_err(db::db_err)?;

    audit::record_audit(
        &transaction,
        actor,
        "lift_sanction",
        Some(user_id),
        Some(target.username),
        None,
        "Sanction levée, compte réactivé".to_string(),
    )
    .await?;

    transaction.commit().await.map_err(db::db_err)?;
    Ok(Ok(()))
}
