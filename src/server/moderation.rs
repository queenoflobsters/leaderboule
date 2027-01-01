//! Logique métier de la modération.
//!
//! Toutes les fonctions publiques reçoivent l'administrateur déjà authentifié
//! par `access::require_admin`. Les modifications de partie sont transactionnelles
//! et commencent par annuler les effets de l'ancienne partie avant d'appliquer
//! les nouveaux, afin que l'Elo et les compteurs restent cohérents.

use std::collections::HashMap;

use dioxus::logger::tracing::warn;
use dioxus::server::ServerFnError;
use sea_orm::{
    sea_query::LockType, ActiveModelTrait, ColumnTrait, Condition, ConnectionTrait,
    DatabaseConnection, DatabaseTransaction, DbBackend, EntityTrait, FromQueryResult,
    PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Set, Statement, TransactionTrait,
};
use uuid::Uuid;

use crate::{
    api::{
        db::global::GameSendItem,
        moderation::{
            ActivityEntry, AuditEntry, GameEditInput, IssuedTemporaryPassword, ModerationGamePage,
            ModerationGamePlayer, ModerationGameSummary, ModerationUserDetail, ModerationUserPage,
            ModerationUserSummary, SanctionInput, UserStatsUpdate,
        },
        types::{SanctionKind, UserRole, UserStatus},
    },
    server::{
        access, audit,
        auth::credentials,
        config, db, elo,
        entities::{activity_log, audit_log, game, game_player, session, user, user_cred},
        utils,
    },
};

const USER_PAGE_SIZE: u64 = 20;
const GAME_PAGE_SIZE: u64 = 12;
const TIMELINE_LIMIT: usize = 80;

fn invalid_id() -> ServerFnError {
    ServerFnError::ServerError {
        message: "Identifiant invalide".to_string(),
        code: 400,
        details: None,
    }
}

fn not_found(message: &str) -> ServerFnError {
    ServerFnError::ServerError {
        message: message.to_string(),
        code: 404,
        details: None,
    }
}

fn summary(user: &user::Model) -> ModerationUserSummary {
    let (is_admin, is_env_admin) = access::effective_admin_with(user, config::admin_emails());
    summary_from_effective_roles(user, is_admin, is_env_admin)
}

#[cfg(test)]
fn summary_with_env_admins(
    user: &user::Model,
    admin_emails: Option<&config::AdminEmailsConfig>,
) -> ModerationUserSummary {
    let (is_admin, is_env_admin) = access::effective_admin_with(user, admin_emails);
    summary_from_effective_roles(user, is_admin, is_env_admin)
}

fn summary_from_effective_roles(
    user: &user::Model,
    is_admin: bool,
    is_env_admin: bool,
) -> ModerationUserSummary {
    ModerationUserSummary {
        id: user.id.to_string(),
        username: user.username.clone(),
        email: user.email.clone(),
        role: if is_admin { UserRole::Admin } else { user.role },
        status: user.status,
        elo: user.elo,
        best_elo: user.best_elo,
        games_played: user.games_played,
        games_won: user.games_won,
        games_lost: user.games_lost() as i64,
        win_ratio: user.win_ratio(),
        member_since: user.member_since.max(0) as u64,
        suspended_until: user.suspended_until.map(|until| until.max(0) as u64),
        status_reason: user.status_reason.clone(),
        is_env_admin,
    }
}

fn activity_label(kind: &str) -> &'static str {
    match kind {
        "login" => "Connexion",
        "logout" => "Déconnexion",
        "game_recorded" => "Partie enregistrée",
        "username_changed" => "Nom modifié",
        "password_changed" => "Mot de passe modifié",
        "sanction" => "Sanction",
        _ => "Activité",
    }
}

fn audit_label(action: &str) -> &'static str {
    match action {
        "update_stats" => "Statistiques modifiées",
        "change_username" => "Nom forcé",
        "reset_password" => "Mot de passe réinitialisé",
        "set_role" => "Rôle modifié",
        "suspend" => "Suspension",
        "ban" => "Bannissement",
        "lift_sanction" => "Sanction levée",
        "update_game" => "Partie modifiée",
        "delete_game" => "Partie supprimée",
        _ => "Action de modération",
    }
}

/// Liste paginée des utilisateurs, avec recherche nom/email et filtre d'état.
pub async fn list_users(
    _actor: &user::Model,
    search: String,
    status: Option<UserStatus>,
    page: u64,
) -> Result<ModerationUserPage, ServerFnError> {
    let mut query = user::Entity::find();
    let search = search.trim();
    db::validate_search_query(search)?;
    db::validate_page(page)?;

    if !search.is_empty() {
        let pattern = format!("%{}%", db::escape_like(search));
        query = query.filter(
            Condition::any()
                .add(user::Column::Username.ilike(pattern.clone()))
                .add(user::Column::Email.ilike(pattern)),
        );
    }

    if let Some(status) = status {
        query = query.filter(user::Column::Status.eq(status));
    }

    let total = query
        .clone()
        .count(db::get().await?)
        .await
        .map_err(db::db_err)?;
    let users = query
        .order_by_desc(user::Column::MemberSince)
        .order_by_asc(user::Column::Username)
        .offset(page.saturating_mul(USER_PAGE_SIZE))
        .limit(USER_PAGE_SIZE)
        .all(db::get().await?)
        .await
        .map_err(db::db_err)?;

    Ok(ModerationUserPage {
        users: users.iter().map(summary).collect(),
        total,
        page,
    })
}

/// Détail complet d'un utilisateur : profil, activité et parties.
pub async fn get_user_detail(
    actor: &user::Model,
    user_id: String,
) -> Result<ModerationUserDetail, ServerFnError> {
    let user_id = Uuid::parse_str(&user_id).map_err(|_| invalid_id())?;
    let db = db::get().await?;

    let user = user::Entity::find_by_id(user_id)
        .one(db)
        .await
        .map_err(db::db_err)?
        .ok_or_else(|| not_found("Utilisateur introuvable"))?;

    let moderated_by = match user.moderated_by {
        Some(actor_id) => user::Entity::find_by_id(actor_id)
            .select_only()
            .column(user::Column::Username)
            .into_tuple::<String>()
            .one(db)
            .await
            .map_err(db::db_err)?,
        None => None,
    };

    let must_change_password = user_cred::Entity::find()
        .select_only()
        .column(user_cred::Column::MustChangePassword)
        .filter(user_cred::Column::UserId.eq(user_id))
        .into_tuple::<bool>()
        .one(db)
        .await
        .map_err(db::db_err)?;
    let has_password = must_change_password.is_some();
    let must_change_password = must_change_password == Some(true);

    let games = games_for_user(db, user_id, 25).await?;
    let logs = activity_log::Entity::find()
        .filter(activity_log::Column::UserId.eq(user_id))
        .order_by_desc(activity_log::Column::CreatedAt)
        .limit(50)
        .all(db)
        .await
        .map_err(db::db_err)?;

    let audit_rows = AuditRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r#"
        SELECT id, actor_username, action, details, target_username, target_game_id, created_at
        FROM audit_logs
        WHERE target_user_id = $1
           OR target_game_id IN (
                SELECT game_id FROM game_players WHERE user_id = $1
           )
        ORDER BY created_at DESC
        LIMIT 50
        "#,
        [user_id.into()],
    ))
    .all(db)
    .await
    .map_err(db::db_err)?;

    let mut timeline: Vec<ActivityEntry> = logs
        .into_iter()
        .map(|log| ActivityEntry {
            kind: log.kind.clone(),
            label: activity_label(&log.kind).to_string(),
            detail: log.description,
            occurred_at: log.created_at.max(0) as u64,
        })
        .collect();

    for game in &games {
        let player = game
            .players
            .iter()
            .find(|player| player.user_id == user_id.to_string());
        let outcome = match player {
            Some(player) if player.won => "victoire",
            Some(_) => "défaite",
            None => "participation",
        };
        timeline.push(ActivityEntry {
            kind: "game".to_string(),
            label: format!("Partie ({outcome})"),
            detail: format!(
                "Score {}-{} le {}",
                game.won_score,
                game.lost_score,
                crate::api::utils::format_date_and_hour(game.played_at)
            ),
            occurred_at: game.played_at,
        });
    }

    for row in audit_rows {
        timeline.push(ActivityEntry {
            kind: "moderation".to_string(),
            label: format!("Modération : {}", audit_label(&row.action)),
            detail: format!("Par {} — {}", row.actor_username, row.details),
            occurred_at: row.created_at.max(0) as u64,
        });
    }

    timeline.sort_by_key(|entry| std::cmp::Reverse(entry.occurred_at));
    timeline.truncate(TIMELINE_LIMIT);

    Ok(ModerationUserDetail {
        user: summary(&user),
        moderated_by,
        activity: timeline,
        games,
        has_password,
        must_change_password,
        is_self: actor.id == user_id,
    })
}

/// Finalise une transaction de modération de façon explicite (commit ou rollback).
async fn finish_transaction<T>(
    transaction: DatabaseTransaction,
    outcome: Result<Result<T, String>, ServerFnError>,
) -> Result<Result<T, String>, ServerFnError> {
    match outcome {
        Ok(Ok(value)) => {
            transaction.commit().await.map_err(db::db_err)?;
            Ok(Ok(value))
        }
        Ok(Err(message)) => {
            transaction.rollback().await.map_err(db::db_err)?;
            Ok(Err(message))
        }
        Err(error) => {
            if transaction.rollback().await.is_err() {
                warn!("Modération : échec du rollback de la transaction");
            }
            Err(error)
        }
    }
}

/// Modifie manuellement l'Elo et les compteurs d'un utilisateur.
pub async fn update_stats(
    actor: &user::Model,
    user_id: String,
    update: UserStatsUpdate,
) -> Result<Result<(), String>, ServerFnError> {
    let db = db::get().await?;
    update_stats_with_db(db, actor, user_id, update).await
}

/// Variante explicite de `update_stats` sur une connexion fournie.
pub(crate) async fn update_stats_with_db(
    db: &DatabaseConnection,
    actor: &user::Model,
    user_id: String,
    update: UserStatsUpdate,
) -> Result<Result<(), String>, ServerFnError> {
    let Ok(user_id) = Uuid::parse_str(&user_id) else {
        return Ok(Err("Identifiant utilisateur invalide".to_string()));
    };

    if update.elo < 0 {
        return Ok(Err("L'Elo ne peut pas être négatif".to_string()));
    }
    if update.games_played < 0 {
        return Ok(Err(
            "Le nombre de parties jouées ne peut pas être négatif".to_string()
        ));
    }
    if update.games_won < 0 || update.games_won > update.games_played {
        return Ok(Err(
            "Le nombre de victoires doit être compris entre 0 et le nombre de parties jouées"
                .to_string(),
        ));
    }
    if update.best_elo < update.elo {
        return Ok(Err(
            "Le record d'Elo doit être supérieur ou égal à l'Elo actuel".to_string(),
        ));
    }

    let transaction = db.begin().await.map_err(db::db_err)?;
    let outcome = update_stats_in_tx(&transaction, actor, user_id, update).await;
    finish_transaction(transaction, outcome).await
}

async fn update_stats_in_tx(
    transaction: &DatabaseTransaction,
    actor: &user::Model,
    user_id: Uuid,
    update: UserStatsUpdate,
) -> Result<Result<(), String>, ServerFnError> {
    // `FOR NO KEY UPDATE` sérialise les modifications tout en restant
    // compatible avec le `FOR KEY SHARE` des clés étrangères (`audit_logs`),
    // évitant un interblocage entre deux mises à jour réciproques.
    let Some(target) = user::Entity::find_by_id(user_id)
        .lock(LockType::NoKeyUpdate)
        .one(transaction)
        .await
        .map_err(db::db_err)?
    else {
        return Ok(Err("Utilisateur introuvable".to_string()));
    };

    let details = format!(
        "Elo {} → {} ; record {} → {} ; parties {} → {} ; victoires {} → {}",
        target.elo,
        update.elo,
        target.best_elo,
        update.best_elo,
        target.games_played,
        update.games_played,
        target.games_won,
        update.games_won
    );

    // Exception documentée dans AGENTS.md : la modération peut fixer `best_elo`
    // manuellement ; le trigger `users_sync_best_elo` conserve le maximum.
    user::ActiveModel {
        id: Set(user_id),
        elo: Set(update.elo),
        best_elo: Set(update.best_elo),
        games_played: Set(update.games_played),
        games_won: Set(update.games_won),
        ..Default::default()
    }
    .update(transaction)
    .await
    .map_err(db::db_err)?;

    audit::record_audit(
        transaction,
        actor,
        "update_stats",
        Some(target.id),
        Some(target.username),
        None,
        details,
    )
    .await?;

    Ok(Ok(()))
}

/// Force le nom d'utilisateur, sans demander son mot de passe à la cible.
pub async fn change_username(
    actor: &user::Model,
    user_id: String,
    new_username: String,
) -> Result<Result<String, String>, ServerFnError> {
    let db = db::get().await?;
    change_username_with_db(db, actor, user_id, new_username).await
}

/// Variante explicite de `change_username` sur une connexion fournie.
pub(crate) async fn change_username_with_db(
    db: &DatabaseConnection,
    actor: &user::Model,
    user_id: String,
    new_username: String,
) -> Result<Result<String, String>, ServerFnError> {
    let Ok(user_id) = Uuid::parse_str(&user_id) else {
        return Ok(Err("Identifiant utilisateur invalide".to_string()));
    };
    let trimmed = match crate::server::auth::account::check_username_validity_with_conn(
        db,
        &new_username,
        user_id,
    )
    .await?
    {
        Ok(username) => username,
        Err(error) => return Ok(Err(error)),
    };

    let transaction = db.begin().await.map_err(db::db_err)?;
    let outcome = change_username_in_tx(&transaction, actor, user_id, trimmed).await;
    finish_transaction(transaction, outcome).await
}

async fn change_username_in_tx(
    transaction: &DatabaseTransaction,
    actor: &user::Model,
    user_id: Uuid,
    trimmed: String,
) -> Result<Result<String, String>, ServerFnError> {
    // `FOR NO KEY UPDATE` fige le nom lu pour l'audit et reste compatible avec
    // les `FOR KEY SHARE` des clés étrangères (`audit_logs`).
    let Some(target) = user::Entity::find_by_id(user_id)
        .lock(LockType::NoKeyUpdate)
        .one(transaction)
        .await
        .map_err(db::db_err)?
    else {
        return Ok(Err("Utilisateur introuvable".to_string()));
    };

    let old_username = target.username.clone();
    let updated = user::ActiveModel {
        id: Set(user_id),
        username: Set(trimmed.clone()),
        ..Default::default()
    }
    .update(transaction)
    .await;

    if let Err(error) = updated {
        if db::is_unique_constraint_violation(&error, "users_username_unique") {
            return Ok(Err("Ce nom d'utilisateur est déjà utilisé".to_string()));
        }
        return Err(db::db_err(error));
    }

    audit::record_audit(
        transaction,
        actor,
        "change_username",
        Some(user_id),
        Some(trimmed.clone()),
        None,
        format!("Nom « {old_username} » → « {trimmed} »"),
    )
    .await?;

    Ok(Ok(trimmed))
}

fn generate_temporary_password() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

/// Réinitialise le mot de passe d'un utilisateur avec un mot de passe temporaire.
///
/// Le mot de passe en clair est renvoyé une seule fois à l'administrateur et
/// n'est jamais journalisé ni audité. Les sessions ouvertes sont fermées et
/// l'utilisateur devra définir un nouveau mot de passe à la prochaine connexion.
pub async fn reset_password(
    actor: &user::Model,
    user_id: String,
) -> Result<Result<IssuedTemporaryPassword, String>, ServerFnError> {
    let db = db::get().await?;
    reset_password_with_db(db, actor, user_id).await
}

pub(crate) async fn reset_password_with_db(
    db: &DatabaseConnection,
    actor: &user::Model,
    user_id: String,
) -> Result<Result<IssuedTemporaryPassword, String>, ServerFnError> {
    let Ok(user_id) = Uuid::parse_str(&user_id) else {
        return Ok(Err("Identifiant utilisateur invalide".to_string()));
    };

    // Vérifie l'existence de la cible avant de générer et hacher le mot de passe
    // temporaire (Argon2 coûteux).
    if user::Entity::find_by_id(user_id)
        .one(db)
        .await
        .map_err(db::db_err)?
        .is_none()
    {
        return Ok(Err("Utilisateur introuvable".to_string()));
    }

    let temporary_password = generate_temporary_password();
    let password_hash = credentials::create_hash(&temporary_password).await?;
    let transaction = db.begin().await.map_err(db::db_err)?;
    let outcome = reset_password_in_tx(&transaction, actor, user_id, &password_hash).await;

    match outcome {
        Ok(Ok(())) => {
            transaction.commit().await.map_err(db::db_err)?;
            Ok(Ok(IssuedTemporaryPassword { temporary_password }))
        }
        Ok(Err(message)) => {
            transaction.rollback().await.map_err(db::db_err)?;
            Ok(Err(message))
        }
        Err(error) => {
            if transaction.rollback().await.is_err() {
                warn!("MODÉRATION : échec du rollback de la réinitialisation de mot de passe");
            }
            Err(error)
        }
    }
}

async fn reset_password_in_tx(
    transaction: &DatabaseTransaction,
    actor: &user::Model,
    user_id: Uuid,
    password_hash: &str,
) -> Result<Result<(), String>, ServerFnError> {
    let Some(target) = user::Entity::find_by_id(user_id)
        .one(transaction)
        .await
        .map_err(db::db_err)?
    else {
        return Ok(Err("Utilisateur introuvable".to_string()));
    };

    transaction
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r#"
            INSERT INTO user_creds (id, user_id, password_hash, must_change_password)
            VALUES ($1, $2, $3, TRUE)
            ON CONFLICT (user_id) DO UPDATE SET
                password_hash = EXCLUDED.password_hash,
                must_change_password = TRUE
            "#,
            [
                Uuid::now_v7().into(),
                user_id.into(),
                password_hash.to_string().into(),
            ],
        ))
        .await
        .map_err(db::db_err)?;

    session::Entity::delete_many()
        .filter(session::Column::UserId.eq(user_id))
        .exec(transaction)
        .await
        .map_err(db::db_err)?;

    audit::record_audit(
        transaction,
        actor,
        "reset_password",
        Some(user_id),
        Some(target.username),
        None,
        "Mot de passe temporaire généré ; toutes les sessions ont été fermées.".to_string(),
    )
    .await?;

    Ok(Ok(()))
}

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

/// Liste paginée des parties, recherche par joueur ou identifiant exact.
pub async fn list_games(
    _actor: &user::Model,
    search: String,
    page: u64,
) -> Result<ModerationGamePage, ServerFnError> {
    let db = db::get().await?;
    list_games_with_conn(db, search, page).await
}

/// Variante explicite de `list_games` sur une connexion fournie.
pub(crate) async fn list_games_with_conn(
    conn: &impl ConnectionTrait,
    search: String,
    page: u64,
) -> Result<ModerationGamePage, ServerFnError> {
    let search = search.trim();
    db::validate_search_query(search)?;
    db::validate_page(page)?;
    let pattern = format!("%{}%", db::escape_like(search));
    let game_id_filter = Uuid::parse_str(search).ok();
    let offset = page.saturating_mul(GAME_PAGE_SIZE) as i64;

    let rows = GameListRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r#"
        SELECT
            g.id,
            g.won_score,
            g.lost_score,
            g.played_at,
            u.username AS recorded_by
        FROM games g
        JOIN users u ON u.id = g.recorded_by
        WHERE (
            $1 = ''
            OR u.username ILIKE $2
            OR g.id = $3
            OR EXISTS (
                SELECT 1
                FROM game_players gp
                JOIN users pu ON pu.id = gp.user_id
                WHERE gp.game_id = g.id AND pu.username ILIKE $2
            )
        )
        ORDER BY g.played_at DESC, g.id DESC
        LIMIT $4 OFFSET $5
        "#,
        [
            search.to_string().into(),
            pattern.clone().into(),
            game_id_filter.into(),
            (GAME_PAGE_SIZE as i64).into(),
            offset.into(),
        ],
    ))
    .all(conn)
    .await
    .map_err(db::db_err)?;

    let total_row = conn
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r#"
            SELECT COUNT(*) AS total
            FROM games g
            JOIN users u ON u.id = g.recorded_by
            WHERE (
                $1 = ''
                OR u.username ILIKE $2
                OR g.id = $3
                OR EXISTS (
                    SELECT 1
                    FROM game_players gp
                    JOIN users pu ON pu.id = gp.user_id
                    WHERE gp.game_id = g.id AND pu.username ILIKE $2
                )
            )
            "#,
            [
                search.to_string().into(),
                pattern.into(),
                game_id_filter.into(),
            ],
        ))
        .await
        .map_err(db::db_err)?;
    let total = match total_row {
        Some(row) => row.try_get::<i64>("", "total").map_err(db::db_err)?.max(0) as u64,
        None => 0,
    };
    let games =
        assemble_game_summaries(conn, rows.into_iter().map(GameSummaryRow::from).collect()).await?;

    Ok(ModerationGamePage { games, total, page })
}

/// Récupère une partie avec ses participants pour l'éditeur.
pub async fn get_game(
    _actor: &user::Model,
    game_id: String,
) -> Result<ModerationGameSummary, ServerFnError> {
    let game_id = Uuid::parse_str(&game_id).map_err(|_| invalid_id())?;
    let db = db::get().await?;

    let row = GameSummaryRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r#"
        SELECT g.id, g.won_score, g.lost_score, g.played_at, u.username AS recorded_by
        FROM games g
        JOIN users u ON u.id = g.recorded_by
        WHERE g.id = $1
        "#,
        [game_id.into()],
    ))
    .one(db)
    .await
    .map_err(db::db_err)?
    .ok_or_else(|| not_found("Partie introuvable"))?;

    assemble_game_summaries(db, vec![row])
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| not_found("Partie introuvable"))
}

/// Modifie le score et les participants d'une partie.
///
/// Les effets de l'ancienne partie sont d'abord annulés pour tous les joueurs,
/// puis la nouvelle version est calculée et appliquée. Le tout dans une seule
/// transaction avec verrouillage des lignes utilisateurs concernées.
pub async fn update_game(
    actor: &user::Model,
    input: GameEditInput,
) -> Result<Result<(), String>, ServerFnError> {
    let db = db::get().await?;
    update_game_with_db(db, actor, input).await
}

/// Variante explicite de `update_game` sur une connexion fournie.
pub(crate) async fn update_game_with_db(
    db: &DatabaseConnection,
    actor: &user::Model,
    input: GameEditInput,
) -> Result<Result<(), String>, ServerFnError> {
    let Ok(game_id) = Uuid::parse_str(&input.game_id) else {
        return Ok(Err("Identifiant de partie invalide".to_string()));
    };

    if input.won_score <= input.lost_score {
        return Ok(Err(
            "Le score de l'équipe gagnante doit être supérieur à celui de l'équipe perdante"
                .to_string(),
        ));
    }
    if input.won_score < 3 {
        return Ok(Err("Le score minimum pour gagner est de 3".to_string()));
    }

    let sent_game = GameSendItem {
        left_score: input.won_score,
        right_score: input.lost_score,
        left_team: input.winning_team.clone(),
        right_team: input.losing_team.clone(),
    };
    if let Err(e) = elo::verify_game(&sent_game) {
        return Ok(Err(e));
    }

    let transaction = db.begin().await.map_err(db::db_err)?;
    let outcome = update_game_in_tx(&transaction, actor, game_id, input).await;
    finish_transaction(transaction, outcome).await
}

async fn update_game_in_tx(
    transaction: &DatabaseTransaction,
    actor: &user::Model,
    game_id: Uuid,
    input: GameEditInput,
) -> Result<Result<(), String>, ServerFnError> {
    let Some(old_game) = game::Entity::find_by_id(game_id)
        .lock_exclusive()
        .one(transaction)
        .await
        .map_err(db::db_err)?
    else {
        return Ok(Err("Partie introuvable".to_string()));
    };

    let old_players = game_player::Entity::find()
        .filter(game_player::Column::GameId.eq(game_id))
        .all(transaction)
        .await
        .map_err(db::db_err)?;

    let [initial_winning_users, initial_losing_users] = match db::map_usernames_with_conn(
        transaction,
        input.winning_team.clone(),
        input.losing_team.clone(),
    )
    .await?
    {
        Ok(teams) => teams,
        Err(e) => return Ok(Err(e)),
    };

    let mut affected_ids: Vec<Uuid> = old_players.iter().map(|player| player.user_id).collect();
    for player in initial_winning_users
        .iter()
        .chain(initial_losing_users.iter())
    {
        if !affected_ids.contains(&player.id) {
            affected_ids.push(player.id);
        }
    }
    affected_ids.sort();
    affected_ids.dedup();

    if affected_ids.is_empty() {
        return Ok(Err("La partie doit contenir au moins un joueur".to_string()));
    }

    // Verrouille les lignes utilisateurs en ordre d'identifiant croissant pour
    // éviter qu'une partie simultanée ne lise un Elo en cours de modification
    // ou ne provoque un interblocage. `FOR NO KEY UPDATE` reste compatible avec
    // les `FOR KEY SHARE` des clés étrangères (`audit_logs`).
    let locked_users = user::Entity::find()
        .filter(user::Column::Id.is_in(affected_ids.clone()))
        .order_by_asc(user::Column::Id)
        .lock(LockType::NoKeyUpdate)
        .all(transaction)
        .await
        .map_err(db::db_err)?;

    if locked_users.len() != affected_ids.len() {
        return Ok(Err(
            "Un ou plusieurs joueurs n'existent plus dans la base de données".to_string(),
        ));
    }

    // Re-résout les pseudonymes sous verrou : un renommage concurrent entre la
    // première résolution et le verrouillage ne doit pas appliquer la partie au
    // mauvais utilisateur.
    let [winning_users, losing_users] = match db::split_teams(
        input.winning_team.clone(),
        input.losing_team.clone(),
        locked_users,
    ) {
        Ok(teams) => teams,
        Err(e) => return Ok(Err(e)),
    };

    // 1. Annuler l'ancienne partie.
    for player in &old_players {
        reverse_game_effect(transaction, player.user_id, player.elo_change, player.won).await?;
    }

    // 2. Relire les Elo après annulation pour calculer les nouveaux changes.
    let refreshed_users = user::Entity::find()
        .filter(user::Column::Id.is_in(affected_ids))
        .all(transaction)
        .await
        .map_err(db::db_err)?;
    let users_by_id: HashMap<Uuid, db::UserWithElo> = refreshed_users
        .into_iter()
        .map(|user| {
            (
                user.id,
                db::UserWithElo {
                    id: user.id,
                    elo: user.elo.max(0) as u64,
                    games_played: user.games_played.max(0) as u64,
                },
            )
        })
        .collect();

    let winning_with_elo: Vec<db::UserWithElo> = winning_users
        .iter()
        .filter_map(|user| users_by_id.get(&user.id).cloned())
        .collect();
    let losing_with_elo: Vec<db::UserWithElo> = losing_users
        .iter()
        .filter_map(|user| users_by_id.get(&user.id).cloned())
        .collect();

    if winning_with_elo.len() != winning_users.len() || losing_with_elo.len() != losing_users.len()
    {
        return Ok(Err(
            "Un ou plusieurs joueurs n'existent plus dans la base de données".to_string(),
        ));
    }

    let updates = elo::compute_changes(
        input.won_score,
        input.lost_score,
        winning_with_elo,
        losing_with_elo,
    );

    // 3. Remplacer les participants et le score.
    game_player::Entity::delete_many()
        .filter(game_player::Column::GameId.eq(game_id))
        .exec(transaction)
        .await
        .map_err(db::db_err)?;

    game::ActiveModel {
        id: Set(game_id),
        won_score: Set(input.won_score as i64),
        lost_score: Set(input.lost_score as i64),
        recorded_by: Set(old_game.recorded_by),
        played_at: Set(old_game.played_at),
    }
    .update(transaction)
    .await
    .map_err(db::db_err)?;

    game_player::Entity::insert_many(updates.iter().map(|update| game_player::ActiveModel {
        game_id: Set(game_id),
        user_id: Set(update.id),
        elo_change: Set(update.elo_change),
        won: Set(update.won),
    }))
    .exec(transaction)
    .await
    .map_err(db::db_err)?;

    // 4. Appliquer les nouveaux effets.
    for update in &updates {
        apply_game_effect(transaction, update.id, update.elo_change, update.won).await?;
    }

    audit::record_audit(
        transaction,
        actor,
        "update_game",
        None,
        None,
        Some(game_id),
        format!(
            "Partie {} : score {}-{} → {}-{} ; gagnants [{}] ; perdants [{}]",
            game_id,
            old_game.won_score,
            old_game.lost_score,
            input.won_score,
            input.lost_score,
            input.winning_team.join(", "),
            input.losing_team.join(", ")
        ),
    )
    .await?;

    Ok(Ok(()))
}

/// Supprime une partie et annule ses effets sur l'Elo et les compteurs.
pub async fn delete_game(
    actor: &user::Model,
    game_id: String,
) -> Result<Result<(), String>, ServerFnError> {
    let db = db::get().await?;
    delete_game_with_db(db, actor, game_id).await
}

/// Variante explicite de `delete_game` sur une connexion fournie.
pub(crate) async fn delete_game_with_db(
    db: &DatabaseConnection,
    actor: &user::Model,
    game_id: String,
) -> Result<Result<(), String>, ServerFnError> {
    let Ok(game_id) = Uuid::parse_str(&game_id) else {
        return Ok(Err("Identifiant de partie invalide".to_string()));
    };

    let transaction = db.begin().await.map_err(db::db_err)?;
    let outcome = delete_game_in_tx(&transaction, actor, game_id).await;
    finish_transaction(transaction, outcome).await
}

async fn delete_game_in_tx(
    transaction: &DatabaseTransaction,
    actor: &user::Model,
    game_id: Uuid,
) -> Result<Result<(), String>, ServerFnError> {
    let Some(game_record) = game::Entity::find_by_id(game_id)
        .lock_exclusive()
        .one(transaction)
        .await
        .map_err(db::db_err)?
    else {
        return Ok(Err("Partie introuvable".to_string()));
    };

    let players = game_player::Entity::find()
        .filter(game_player::Column::GameId.eq(game_id))
        .all(transaction)
        .await
        .map_err(db::db_err)?;

    let mut user_ids: Vec<Uuid> = players.iter().map(|player| player.user_id).collect();
    user_ids.sort();
    user_ids.dedup();
    // `FOR NO KEY UPDATE` sérialise les modifications tout en restant
    // compatible avec le `FOR KEY SHARE` des clés étrangères (`audit_logs`).
    let locked_users = user::Entity::find()
        .filter(user::Column::Id.is_in(user_ids.clone()))
        .order_by_asc(user::Column::Id)
        .lock(LockType::NoKeyUpdate)
        .all(transaction)
        .await
        .map_err(db::db_err)?;

    if locked_users.len() != user_ids.len() {
        return Ok(Err(
            "Un ou plusieurs joueurs n'existent plus dans la base de données".to_string(),
        ));
    }

    for player in &players {
        reverse_game_effect(transaction, player.user_id, player.elo_change, player.won).await?;
    }

    // Les participations sont supprimées en cascade par PostgreSQL.
    game::Entity::delete_by_id(game_id)
        .exec(transaction)
        .await
        .map_err(db::db_err)?;

    audit::record_audit(
        transaction,
        actor,
        "delete_game",
        None,
        None,
        Some(game_id),
        format!(
            "Partie {} supprimée (score {}-{}, {} joueur(s))",
            game_id,
            game_record.won_score,
            game_record.lost_score,
            players.len()
        ),
    )
    .await?;

    Ok(Ok(()))
}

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

/// Annule les effets d'une participation : Elo, parties jouées et victoires.
///
/// `games_won` est borné par le nouveau `games_played` pour rester valide même
/// si un administrateur a édité les statistiques à la main entre-temps.
async fn reverse_game_effect(
    conn: &impl sea_orm::ConnectionTrait,
    user_id: Uuid,
    elo_change: i64,
    won: bool,
) -> Result<(), ServerFnError> {
    conn.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r#"
        UPDATE users
        SET elo = GREATEST(0, elo - $1),
            games_played = GREATEST(0, games_played - 1),
            games_won = LEAST(
                GREATEST(0, games_won - $2),
                GREATEST(0, games_played - 1)
            )
        WHERE id = $3
        "#,
        [elo_change.into(), i64::from(won).into(), user_id.into()],
    ))
    .await
    .map_err(db::db_err)?;

    Ok(())
}

/// Applique les effets d'une nouvelle participation.
async fn apply_game_effect(
    conn: &impl sea_orm::ConnectionTrait,
    user_id: Uuid,
    elo_change: i64,
    won: bool,
) -> Result<(), ServerFnError> {
    conn.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r#"
        UPDATE users
        SET elo = GREATEST(0, elo + $1),
            games_played = games_played + 1,
            games_won = games_won + $2
        WHERE id = $3
        "#,
        [elo_change.into(), i64::from(won).into(), user_id.into()],
    ))
    .await
    .map_err(db::db_err)?;

    Ok(())
}

/// Récupère les parties d'un utilisateur pour l'inspecteur.
async fn games_for_user(
    conn: &impl ConnectionTrait,
    user_id: Uuid,
    limit: u64,
) -> Result<Vec<ModerationGameSummary>, ServerFnError> {
    let rows = GameSummaryRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r#"
        SELECT g.id, g.won_score, g.lost_score, g.played_at, u.username AS recorded_by
        FROM games g
        JOIN users u ON u.id = g.recorded_by
        JOIN game_players gp ON gp.game_id = g.id
        WHERE gp.user_id = $1
        ORDER BY g.played_at DESC, g.id DESC
        LIMIT $2
        "#,
        [user_id.into(), (limit as i64).into()],
    ))
    .all(conn)
    .await
    .map_err(db::db_err)?;

    assemble_game_summaries(conn, rows).await
}

/// Complète les lignes de partie avec la liste de leurs participants.
async fn assemble_game_summaries(
    conn: &impl ConnectionTrait,
    rows: Vec<GameSummaryRow>,
) -> Result<Vec<ModerationGameSummary>, ServerFnError> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let game_ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
    let participants = game_player::Entity::find()
        .find_also_related(user::Entity)
        .filter(game_player::Column::GameId.is_in(game_ids))
        .all(conn)
        .await
        .map_err(db::db_err)?;

    let mut players_by_game: HashMap<Uuid, Vec<ModerationGamePlayer>> = HashMap::new();
    for (participation, user) in participants {
        let Some(user) = user else {
            continue;
        };
        players_by_game
            .entry(participation.game_id)
            .or_default()
            .push(ModerationGamePlayer {
                user_id: user.id.to_string(),
                username: user.username,
                elo: user.elo,
                elo_change: participation.elo_change,
                won: participation.won,
            });
    }

    for players in players_by_game.values_mut() {
        players.sort_by(|a, b| b.won.cmp(&a.won).then_with(|| a.username.cmp(&b.username)));
    }

    Ok(rows
        .into_iter()
        .map(|row| ModerationGameSummary {
            id: row.id.to_string(),
            won_score: row.won_score,
            lost_score: row.lost_score,
            played_at: row.played_at.max(0) as u64,
            recorded_by: row.recorded_by,
            players: players_by_game.remove(&row.id).unwrap_or_default(),
        })
        .collect())
}

#[derive(FromQueryResult)]
struct GameSummaryRow {
    id: Uuid,
    won_score: i64,
    lost_score: i64,
    played_at: i64,
    recorded_by: String,
}

#[derive(FromQueryResult)]
struct GameListRow {
    id: Uuid,
    won_score: i64,
    lost_score: i64,
    played_at: i64,
    recorded_by: String,
}

impl From<GameListRow> for GameSummaryRow {
    fn from(row: GameListRow) -> Self {
        Self {
            id: row.id,
            won_score: row.won_score,
            lost_score: row.lost_score,
            played_at: row.played_at,
            recorded_by: row.recorded_by,
        }
    }
}

#[derive(FromQueryResult)]
struct AuditRow {
    actor_username: String,
    action: String,
    details: String,
    created_at: i64,
}

#[cfg(test)]
mod tests {
    use sea_orm::{
        sea_query::LockType, ActiveModelTrait, ColumnTrait, EntityTrait, PaginatorTrait,
        QueryFilter, QueryOrder, QuerySelect, Set, TransactionTrait,
    };
    use std::time::Duration;
    use uuid::Uuid;

    use crate::{
        api::{
            db::global::GameSendItem,
            moderation::{GameEditInput, SanctionInput, UserStatsUpdate},
            types::{SanctionKind, UserRole, UserStatus},
        },
        server::{
            access,
            auth::credentials,
            config::AdminEmailsConfig,
            db::{self, UserWithElo},
            elo,
            entities::{audit_log, game, game_player, session, user, user_cred},
            test_support::TestDatabase,
        },
    };

    use super::{
        apply_sanction_with_db, change_username_with_db, delete_game_with_db,
        generate_temporary_password, list_games_with_conn, reset_password_with_db,
        set_role_with_db, summary_with_env_admins, update_game_with_db, update_stats_with_db,
    };
    use crate::server::auth::UserAuthTry;

    async fn setup_database() -> Option<TestDatabase> {
        TestDatabase::create_migrated().await
    }

    async fn seed_user_with_email(
        database: &TestDatabase,
        username: &str,
        email: &str,
        with_credentials: Option<&str>,
        role: UserRole,
    ) -> Uuid {
        let user_id = Uuid::now_v7();
        user::ActiveModel {
            id: Set(user_id),
            email: Set(email.to_string()),
            username: Set(username.to_string()),
            member_since: Set(0),
            elo: Set(400),
            games_played: Set(0),
            games_won: Set(0),
            role: Set(role),
            status: Set(UserStatus::Active),
            suspended_until: Set(None),
            status_reason: Set(None),
            moderated_at: Set(None),
            moderated_by: Set(None),
            ..Default::default()
        }
        .insert(&database.connection)
        .await
        .expect("insertion utilisateur de test impossible");

        if let Some(password) = with_credentials {
            let password_hash = credentials::create_hash(password)
                .await
                .expect("hash de test impossible");
            user_cred::ActiveModel {
                id: Set(Uuid::now_v7()),
                user_id: Set(user_id),
                password_hash: Set(password_hash),
                must_change_password: Set(false),
            }
            .insert(&database.connection)
            .await
            .expect("insertion identifiants de test impossible");
        }

        user_id
    }

    async fn seed_user(
        database: &TestDatabase,
        username: &str,
        with_credentials: Option<&str>,
        role: UserRole,
    ) -> Uuid {
        let email = format!("test-{}@example.com", Uuid::now_v7().simple());
        seed_user_with_email(database, username, &email, with_credentials, role).await
    }

    fn admin_emails(raw: &str) -> AdminEmailsConfig {
        AdminEmailsConfig::parse(raw).expect("liste ADMIN_EMAILS valide")
    }

    fn user_model(role: UserRole, email: &str) -> user::Model {
        user::Model {
            id: Uuid::now_v7(),
            email: email.to_string(),
            username: "test-user".to_string(),
            member_since: 0,
            elo: 400,
            best_elo: 400,
            games_played: 0,
            games_won: 0,
            role,
            status: UserStatus::Active,
            suspended_until: None,
            status_reason: None,
            moderated_at: None,
            moderated_by: None,
        }
    }

    async fn insert_session(database: &TestDatabase, user_id: Uuid) {
        session::ActiveModel {
            id: Set(Uuid::now_v7()),
            user_id: Set(user_id),
            expires_at: Set(4_000_000_000),
        }
        .insert(&database.connection)
        .await
        .expect("insertion session de test impossible");
    }

    async fn seed_game(
        database: &TestDatabase,
        recorder_username: &str,
        winning_team: &[&str],
        losing_team: &[&str],
        won_score: u64,
        lost_score: u64,
    ) -> Uuid {
        let recorder = user::Entity::find()
            .filter(user::Column::Username.eq(recorder_username))
            .one(&database.connection)
            .await
            .expect("lecture du rapporteur impossible")
            .expect("rapporteur présent");
        let result = db::register_game_with_db(
            &database.connection,
            recorder.id,
            GameSendItem {
                left_score: won_score,
                right_score: lost_score,
                left_team: winning_team.iter().map(|name| name.to_string()).collect(),
                right_team: losing_team.iter().map(|name| name.to_string()).collect(),
            },
        )
        .await
        .expect("appel register_game impossible");
        assert_eq!(result, Ok(()), "enregistrement de partie de test attendu");

        game::Entity::find()
            .order_by_desc(game::Column::PlayedAt)
            .order_by_desc(game::Column::Id)
            .one(&database.connection)
            .await
            .expect("lecture partie impossible")
            .expect("partie créée")
            .id
    }

    async fn load_actor(database: &TestDatabase, username: &str) -> user::Model {
        let id = seed_user(database, username, None, UserRole::Admin).await;
        user::Entity::find_by_id(id)
            .one(&database.connection)
            .await
            .expect("lecture acteur impossible")
            .expect("acteur présent")
    }

    #[test]
    fn temporary_password_is_64_hex_chars_and_random() {
        let first = generate_temporary_password();
        let second = generate_temporary_password();
        assert_eq!(first.len(), 64);
        assert!(first.chars().all(|character| character.is_ascii_hexdigit()));
        assert_ne!(first, second);
    }

    #[tokio::test]
    async fn reset_password_issues_temporary_password_upserts_credentials_revokes_sessions_and_audits(
    ) {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor_id = seed_user(
            &database,
            "admin-reset",
            Some("admin-password"),
            UserRole::Admin,
        )
        .await;
        let actor = user::Entity::find_by_id(actor_id)
            .one(&database.connection)
            .await
            .expect("lecture de l'administrateur impossible")
            .expect("administrateur introuvable");
        let target_id = seed_user(
            &database,
            "target-reset",
            Some("ancien-mot-de-passe"),
            UserRole::User,
        )
        .await;
        insert_session(&database, target_id).await;
        insert_session(&database, target_id).await;

        let issued = reset_password_with_db(&database.connection, &actor, target_id.to_string())
            .await
            .expect("réinitialisation impossible")
            .expect("réinitialisation attendue");

        assert_eq!(issued.temporary_password.len(), 64);
        assert!(issued
            .temporary_password
            .chars()
            .all(|character| character.is_ascii_hexdigit()));

        let credential = user_cred::Entity::find()
            .filter(user_cred::Column::UserId.eq(target_id))
            .one(&database.connection)
            .await
            .expect("lecture des identifiants impossible")
            .expect("identifiants introuvables");
        assert!(credential.must_change_password);

        assert_eq!(
            credentials::verify_with_conn(&database.connection, target_id, "ancien-mot-de-passe")
                .await
                .expect("vérification de l'ancien mot de passe impossible"),
            UserAuthTry::WrongPassword
        );
        assert_eq!(
            credentials::verify_with_conn(
                &database.connection,
                target_id,
                &issued.temporary_password
            )
            .await
            .expect("vérification du mot de passe temporaire impossible"),
            UserAuthTry::PasswordChangeRequired(target_id)
        );

        let sessions = session::Entity::find()
            .filter(session::Column::UserId.eq(target_id))
            .all(&database.connection)
            .await
            .expect("lecture des sessions impossible");
        assert!(sessions.is_empty());

        let audits = audit_log::Entity::find()
            .filter(audit_log::Column::TargetUserId.eq(target_id))
            .all(&database.connection)
            .await
            .expect("lecture de l'audit impossible");
        assert_eq!(audits.len(), 1);
        assert_eq!(audits[0].action, "reset_password");
        assert!(!audits[0].details.contains(&issued.temporary_password));

        // Un compte sans ligne user_creds reçoit une insertion avec le drapeau.
        let passwordless_id =
            seed_user(&database, "passwordless-reset", None, UserRole::User).await;
        let inserted =
            reset_password_with_db(&database.connection, &actor, passwordless_id.to_string())
                .await
                .expect("réinitialisation du compte sans mot de passe impossible")
                .expect("réinitialisation attendue");
        let credential = user_cred::Entity::find()
            .filter(user_cred::Column::UserId.eq(passwordless_id))
            .one(&database.connection)
            .await
            .expect("lecture des identifiants impossible")
            .expect("identifiants insérés attendus");
        assert!(credential.must_change_password);
        assert_eq!(
            credentials::verify_with_conn(
                &database.connection,
                passwordless_id,
                &inserted.temporary_password
            )
            .await
            .expect("vérification du mot de passe temporaire impossible"),
            UserAuthTry::PasswordChangeRequired(passwordless_id)
        );

        database.cleanup().await;
    }

    #[tokio::test]
    async fn reset_password_unknown_user_fails_without_side_effects() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor_id = seed_user(
            &database,
            "admin-reset-missing",
            Some("admin-password"),
            UserRole::Admin,
        )
        .await;
        let actor = user::Entity::find_by_id(actor_id)
            .one(&database.connection)
            .await
            .expect("lecture de l'administrateur impossible")
            .expect("administrateur introuvable");

        let outcome =
            reset_password_with_db(&database.connection, &actor, Uuid::now_v7().to_string())
                .await
                .expect("réinitialisation impossible");
        match outcome {
            Err(message) => assert_eq!(message, "Utilisateur introuvable"),
            Ok(_) => panic!("réinitialisation inattendue pour un utilisateur absent"),
        }

        let audits = audit_log::Entity::find()
            .all(&database.connection)
            .await
            .expect("lecture de l'audit impossible");
        assert!(audits.is_empty());

        database.cleanup().await;
    }

    #[test]
    fn moderation_summary_reflects_effective_env_admin_and_removal() {
        let listed = admin_emails("env-admin@example.com");
        let removed = admin_emails("");
        let env_only = user_model(UserRole::User, "env-admin@example.com");
        let persisted = user_model(UserRole::Admin, "persisted@example.com");

        let summary = summary_with_env_admins(&env_only, Some(&listed));
        assert_eq!(summary.role, UserRole::Admin);
        assert!(summary.is_env_admin);
        assert_eq!(env_only.role, UserRole::User);

        let summary = summary_with_env_admins(&env_only, Some(&removed));
        assert_eq!(summary.role, UserRole::User);
        assert!(!summary.is_env_admin);

        let summary = summary_with_env_admins(&persisted, Some(&removed));
        assert_eq!(summary.role, UserRole::Admin);
        assert!(!summary.is_env_admin);
    }

    #[tokio::test]
    async fn env_protection_lifts_after_removal_for_persisted_admin() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor_id = seed_user(
            &database,
            "persisted-actor",
            Some("admin-password"),
            UserRole::Admin,
        )
        .await;
        let actor = user::Entity::find_by_id(actor_id)
            .one(&database.connection)
            .await
            .expect("lecture de l'administrateur impossible")
            .expect("administrateur introuvable");
        let target_id = seed_user_with_email(
            &database,
            "persisted-target",
            "persisted@example.com",
            None,
            UserRole::Admin,
        )
        .await;

        let listed = admin_emails("PERSISTED@example.com");
        let removed = admin_emails("");
        let target = user::Entity::find_by_id(target_id)
            .one(&database.connection)
            .await
            .expect("lecture de la cible impossible")
            .expect("cible introuvable");
        assert!(access::is_env_admin_with(Some(&listed), &target.email));
        assert!(access::is_admin_with_env_admins(&target, Some(&removed)));

        let demotion = set_role_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            UserRole::User,
            Some(&listed),
        )
        .await
        .expect("rétrogradation impossible");
        assert_eq!(
            demotion,
            Err(
                "Cet utilisateur est administrateur via ADMIN_EMAILS et ne peut pas être rétrogradé"
                    .to_string()
            )
        );

        let sanction = SanctionInput {
            kind: SanctionKind::Ban,
            reason: "motif de test".to_string(),
            duration_hours: None,
        };
        let refused = apply_sanction_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            sanction.clone(),
            Some(&listed),
        )
        .await
        .expect("sanction impossible");
        assert_eq!(
            refused,
            Err(
                "Retirez d'abord le rôle administrateur avant de sanctionner ce compte".to_string()
            )
        );

        let still_admin = user::Entity::find_by_id(target_id)
            .one(&database.connection)
            .await
            .expect("lecture de la cible impossible")
            .expect("cible introuvable");
        assert_eq!(still_admin.role, UserRole::Admin);

        let demotion = set_role_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            UserRole::User,
            Some(&removed),
        )
        .await
        .expect("rétrogradation impossible");
        assert_eq!(demotion, Ok(()));

        let sanction_result = apply_sanction_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            sanction,
            Some(&removed),
        )
        .await
        .expect("sanction impossible");
        assert_eq!(sanction_result, Ok(()));

        let demoted_and_banned = user::Entity::find_by_id(target_id)
            .one(&database.connection)
            .await
            .expect("lecture de la cible impossible")
            .expect("cible introuvable");
        assert_eq!(demoted_and_banned.role, UserRole::User);
        assert_eq!(demoted_and_banned.status, UserStatus::Banned);

        database.cleanup().await;
    }

    #[tokio::test]
    async fn env_only_admin_loses_override_without_db_role_write() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor_id = seed_user(
            &database,
            "env-only-actor",
            Some("admin-password"),
            UserRole::Admin,
        )
        .await;
        let actor = user::Entity::find_by_id(actor_id)
            .one(&database.connection)
            .await
            .expect("lecture de l'administrateur impossible")
            .expect("administrateur introuvable");
        let target_id = seed_user_with_email(
            &database,
            "env-only-target",
            "env-only@example.com",
            None,
            UserRole::User,
        )
        .await;

        let listed = admin_emails("ENV-ONLY@example.com");
        let removed = admin_emails("");
        let target = user::Entity::find_by_id(target_id)
            .one(&database.connection)
            .await
            .expect("lecture de la cible impossible")
            .expect("cible introuvable");
        assert!(access::is_admin_with_env_admins(&target, Some(&listed)));
        assert_eq!(target.role, UserRole::User);

        let demotion = set_role_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            UserRole::User,
            Some(&listed),
        )
        .await
        .expect("rétrogradation impossible");
        assert!(matches!(demotion, Err(message) if message.contains("ADMIN_EMAILS")));

        let sanction = SanctionInput {
            kind: SanctionKind::Suspend,
            reason: "motif de test".to_string(),
            duration_hours: Some(1),
        };
        let refused = apply_sanction_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            sanction.clone(),
            Some(&listed),
        )
        .await
        .expect("sanction impossible");
        assert!(matches!(refused, Err(message) if message.contains("administrateur")));

        let still_user = user::Entity::find_by_id(target_id)
            .one(&database.connection)
            .await
            .expect("lecture de la cible impossible")
            .expect("cible introuvable");
        assert_eq!(still_user.role, UserRole::User);

        assert!(!access::is_admin_with_env_admins(
            &still_user,
            Some(&removed)
        ));

        let demotion = set_role_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            UserRole::User,
            Some(&removed),
        )
        .await
        .expect("rétrogradation impossible");
        assert_eq!(demotion, Ok(()));

        let sanction_result = apply_sanction_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            sanction,
            Some(&removed),
        )
        .await
        .expect("sanction impossible");
        assert_eq!(sanction_result, Ok(()));

        let after_removal = user::Entity::find_by_id(target_id)
            .one(&database.connection)
            .await
            .expect("lecture de la cible impossible")
            .expect("cible introuvable");
        assert_eq!(after_removal.role, UserRole::User);
        assert_eq!(after_removal.status, UserStatus::Suspended);

        database.cleanup().await;
    }

    #[tokio::test]
    async fn env_admin_promotion_is_a_no_op_and_never_persisted() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor_id = seed_user_with_email(
            &database,
            "env-self",
            "env-self@example.com",
            Some("admin-password"),
            UserRole::User,
        )
        .await;
        let target_id = seed_user_with_email(
            &database,
            "env-target",
            "env-target@example.com",
            None,
            UserRole::User,
        )
        .await;
        let actor = user::Entity::find_by_id(actor_id)
            .one(&database.connection)
            .await
            .expect("lecture de l'administrateur impossible")
            .expect("administrateur introuvable");
        let listed = admin_emails("ENV-SELF@example.com, env-target@example.com");

        let self_promotion = set_role_with_db(
            &database.connection,
            &actor,
            actor_id.to_string(),
            UserRole::Admin,
            Some(&listed),
        )
        .await
        .expect("promotion impossible");
        assert_eq!(self_promotion, Ok(()));

        let target_promotion = set_role_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            UserRole::Admin,
            Some(&listed),
        )
        .await
        .expect("promotion impossible");
        assert_eq!(target_promotion, Ok(()));

        let self_demotion = set_role_with_db(
            &database.connection,
            &actor,
            actor_id.to_string(),
            UserRole::User,
            Some(&listed),
        )
        .await
        .expect("rétrogradation impossible");
        assert_eq!(
            self_demotion,
            Err("Vous ne pouvez pas retirer votre propre rôle administrateur".to_string())
        );

        for user_id in [actor_id, target_id] {
            let stored = user::Entity::find_by_id(user_id)
                .one(&database.connection)
                .await
                .expect("lecture de la cible impossible")
                .expect("cible introuvable");
            assert_eq!(stored.role, UserRole::User);
        }

        let audits = audit_log::Entity::find()
            .all(&database.connection)
            .await
            .expect("lecture de l'audit impossible");
        assert!(audits.is_empty());

        database.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn update_stats_and_register_game_are_serialized() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor = load_actor(&database, "stats-actor").await;
        let target_id = seed_user(&database, "stats-target", None, UserRole::User).await;
        let opponent_id = seed_user(&database, "stats-opponent", None, UserRole::User).await;

        let update = UserStatsUpdate {
            elo: 1000,
            best_elo: 1000,
            games_played: 10,
            games_won: 5,
        };
        // Verrou témoin sur la cible : les deux opérations doivent l'attendre
        // avant de lire/écrire les statistiques.
        let monitor = database
            .connection
            .begin()
            .await
            .expect("transaction témoin");
        user::Entity::find_by_id(target_id)
            .lock_exclusive()
            .one(&monitor)
            .await
            .expect("verrouillage témoin impossible")
            .expect("cible présente");
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(3));

        let stats_db = database.connection.clone();
        let stats_actor = actor.clone();
        let stats_barrier = barrier.clone();
        let stats_task = tokio::spawn(async move {
            stats_barrier.wait().await;
            update_stats_with_db(&stats_db, &stats_actor, target_id.to_string(), update).await
        });
        let game_db = database.connection.clone();
        let game_barrier = barrier.clone();
        let game_task = tokio::spawn(async move {
            game_barrier.wait().await;
            db::register_game_with_db(
                &game_db,
                target_id,
                GameSendItem {
                    left_score: 13,
                    right_score: 8,
                    left_team: vec!["stats-target".to_string()],
                    right_team: vec!["stats-opponent".to_string()],
                },
            )
            .await
        });
        barrier.wait().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        monitor
            .rollback()
            .await
            .expect("libération du verrou témoin");
        let stats_result = stats_task.await.expect("tâche update_stats");
        let game_result = game_task.await.expect("tâche register_game");
        assert_eq!(stats_result.expect("update_stats impossible"), Ok(()));
        assert_eq!(game_result.expect("register_game impossible"), Ok(()));

        let apply_game = |target: (i64, i64, i64, i64), opponent: (i64, i64, i64, i64)| {
            let changes = elo::compute_changes(
                13,
                8,
                vec![UserWithElo {
                    id: target_id,
                    elo: target.0.max(0) as u64,
                    games_played: target.2.max(0) as u64,
                }],
                vec![UserWithElo {
                    id: opponent_id,
                    elo: opponent.0.max(0) as u64,
                    games_played: opponent.2.max(0) as u64,
                }],
            );
            let mut new_target = target;
            let mut new_opponent = opponent;
            for update in changes {
                let stats = if update.id == target_id {
                    &mut new_target
                } else {
                    &mut new_opponent
                };
                stats.0 = (stats.0 + update.elo_change).max(0);
                stats.1 = stats.1.max(stats.0);
                stats.2 += 1;
                if update.won {
                    stats.3 += 1;
                }
            }
            (new_target, new_opponent)
        };
        let initial = (400i64, 400i64, 0i64, 0i64);
        let after_stats = (1000i64, 1000i64, 10i64, 5i64);
        let update_then_game = apply_game(after_stats, initial);
        let (_, game_then_update_opponent) = apply_game(initial, initial);
        let game_then_update = (after_stats, game_then_update_opponent);

        let stored_target = user::Entity::find_by_id(target_id)
            .one(&database.connection)
            .await
            .expect("lecture cible impossible")
            .expect("cible présente");
        let stored_opponent = user::Entity::find_by_id(opponent_id)
            .one(&database.connection)
            .await
            .expect("lecture adversaire impossible")
            .expect("adversaire présent");
        let actual = (
            (
                stored_target.elo,
                stored_target.best_elo,
                stored_target.games_played,
                stored_target.games_won,
            ),
            (
                stored_opponent.elo,
                stored_opponent.best_elo,
                stored_opponent.games_played,
                stored_opponent.games_won,
            ),
        );
        assert!(
            actual == update_then_game || actual == game_then_update,
            "état non sérialisé : {actual:?} ; attendu {update_then_game:?} ou {game_then_update:?}"
        );

        database.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn update_stats_uses_no_key_update_lock_compatible_with_key_share() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor = load_actor(&database, "stats-lock-actor").await;
        let target_id = seed_user(&database, "stats-lock-target", None, UserRole::User).await;

        // Un `FOR KEY SHARE` (comme celui pris par les clés étrangères
        // d'audit_logs) ne doit pas bloquer `update_stats`.
        let monitor = database
            .connection
            .begin()
            .await
            .expect("transaction témoin");
        user::Entity::find_by_id(target_id)
            .lock(LockType::KeyShare)
            .one(&monitor)
            .await
            .expect("verrouillage témoin impossible")
            .expect("cible présente");

        let update = UserStatsUpdate {
            elo: 1000,
            best_elo: 1000,
            games_played: 10,
            games_won: 5,
        };
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            update_stats_with_db(&database.connection, &actor, target_id.to_string(), update),
        )
        .await;
        monitor
            .rollback()
            .await
            .expect("libération du verrou témoin");
        let result = result
            .expect("update_stats ne doit pas attendre un FOR KEY SHARE")
            .expect("update_stats impossible");
        assert_eq!(result, Ok(()));

        database.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_delete_game_reverses_effects_once() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor = load_actor(&database, "delete-actor").await;
        let winner_id = seed_user(&database, "delete-winner", None, UserRole::User).await;
        let loser_id = seed_user(&database, "delete-loser", None, UserRole::User).await;
        let game_id = seed_game(
            &database,
            "delete-winner",
            &["delete-winner"],
            &["delete-loser"],
            13,
            8,
        )
        .await;

        // Verrou témoin sur la partie : les deux suppressions doivent
        // l'attendre avant de lire et d'annuler ses effets.
        let monitor = database
            .connection
            .begin()
            .await
            .expect("transaction témoin");
        game::Entity::find_by_id(game_id)
            .lock_exclusive()
            .one(&monitor)
            .await
            .expect("verrouillage témoin impossible")
            .expect("partie témoin présente");
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(3));

        let first_db = database.connection.clone();
        let first_actor = actor.clone();
        let first_game = game_id.to_string();
        let first_barrier = barrier.clone();
        let first = tokio::spawn(async move {
            first_barrier.wait().await;
            delete_game_with_db(&first_db, &first_actor, first_game).await
        });
        let second_db = database.connection.clone();
        let second_actor = actor.clone();
        let second_game = game_id.to_string();
        let second_barrier = barrier.clone();
        let second = tokio::spawn(async move {
            second_barrier.wait().await;
            delete_game_with_db(&second_db, &second_actor, second_game).await
        });
        barrier.wait().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        monitor
            .rollback()
            .await
            .expect("libération du verrou témoin");
        let first = first.await.expect("tâche 1").expect("appel 1");
        let second = second.await.expect("tâche 2").expect("appel 2");
        let results = [first, second];
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(
            results
                .iter()
                .filter(|result| matches!(result, Err(message) if message == "Partie introuvable"))
                .count(),
            1
        );

        assert_eq!(
            game::Entity::find()
                .count(&database.connection)
                .await
                .expect("comptage parties"),
            0
        );
        assert_eq!(
            game_player::Entity::find()
                .count(&database.connection)
                .await
                .expect("comptage participations"),
            0
        );
        for user_id in [winner_id, loser_id] {
            let stored = user::Entity::find_by_id(user_id)
                .one(&database.connection)
                .await
                .expect("lecture utilisateur impossible")
                .expect("utilisateur présent");
            assert_eq!(stored.elo, 400);
            assert_eq!(stored.games_played, 0);
            assert_eq!(stored.games_won, 0);
        }

        database.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_update_and_delete_game_never_double_reverses() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor = load_actor(&database, "race-actor").await;
        let winner_id = seed_user(&database, "race-winner", None, UserRole::User).await;
        let loser_id = seed_user(&database, "race-loser", None, UserRole::User).await;
        let game_id = seed_game(
            &database,
            "race-winner",
            &["race-winner"],
            &["race-loser"],
            13,
            8,
        )
        .await;

        let update_input = GameEditInput {
            game_id: game_id.to_string(),
            won_score: 13,
            lost_score: 0,
            winning_team: vec!["race-winner".to_string()],
            losing_team: vec!["race-loser".to_string()],
        };
        // Verrou témoin sur la partie : modification et suppression doivent
        // l'attendre avant de lire l'ancien état.
        let monitor = database
            .connection
            .begin()
            .await
            .expect("transaction témoin");
        game::Entity::find_by_id(game_id)
            .lock_exclusive()
            .one(&monitor)
            .await
            .expect("verrouillage témoin impossible")
            .expect("partie témoin présente");
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(3));

        let update_db = database.connection.clone();
        let update_actor = actor.clone();
        let update_barrier = barrier.clone();
        let update = tokio::spawn(async move {
            update_barrier.wait().await;
            update_game_with_db(&update_db, &update_actor, update_input).await
        });
        let delete_db = database.connection.clone();
        let delete_actor = actor;
        let delete_game_id = game_id.to_string();
        let delete_barrier = barrier.clone();
        let delete = tokio::spawn(async move {
            delete_barrier.wait().await;
            delete_game_with_db(&delete_db, &delete_actor, delete_game_id).await
        });
        barrier.wait().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        monitor
            .rollback()
            .await
            .expect("libération du verrou témoin");
        let update_result = update.await.expect("tâche update").expect("appel update");
        let delete_result = delete.await.expect("tâche delete").expect("appel delete");
        assert_eq!(delete_result, Ok(()));
        assert!(
            update_result == Ok(()) || update_result == Err("Partie introuvable".to_string()),
            "résultat update inattendu : {update_result:?}"
        );

        assert_eq!(
            game::Entity::find()
                .count(&database.connection)
                .await
                .expect("comptage parties"),
            0
        );
        assert_eq!(
            game_player::Entity::find()
                .count(&database.connection)
                .await
                .expect("comptage participations"),
            0
        );
        for user_id in [winner_id, loser_id] {
            let stored = user::Entity::find_by_id(user_id)
                .one(&database.connection)
                .await
                .expect("lecture utilisateur impossible")
                .expect("utilisateur présent");
            assert_eq!(stored.elo, 400);
            assert_eq!(stored.games_played, 0);
            assert_eq!(stored.games_won, 0);
        }

        database.cleanup().await;
    }

    #[tokio::test]
    async fn list_games_total_is_kept_for_out_of_range_pages_and_exact_id_search() {
        let Some(database) = setup_database().await else {
            return;
        };
        let _a = seed_user(&database, "game-search-a", None, UserRole::User).await;
        let _b = seed_user(&database, "game-search-b", None, UserRole::User).await;
        let _c = seed_user(&database, "game-search-c", None, UserRole::User).await;
        let _d = seed_user(&database, "game-search-d", None, UserRole::User).await;
        let game_a = seed_game(
            &database,
            "game-search-a",
            &["game-search-a"],
            &["game-search-b"],
            13,
            8,
        )
        .await;
        let _game_b = seed_game(
            &database,
            "game-search-c",
            &["game-search-c"],
            &["game-search-d"],
            13,
            5,
        )
        .await;

        let out_of_range = list_games_with_conn(&database.connection, String::new(), 99)
            .await
            .expect("liste hors bornes impossible");
        assert!(out_of_range.games.is_empty());
        assert_eq!(out_of_range.total, 2);
        assert_eq!(out_of_range.page, 99);

        let first_page = list_games_with_conn(&database.connection, String::new(), 0)
            .await
            .expect("liste page 0 impossible");
        assert_eq!(first_page.games.len(), 2);
        assert_eq!(first_page.total, 2);

        let by_player = list_games_with_conn(&database.connection, "search-a".to_string(), 0)
            .await
            .expect("recherche joueur impossible");
        assert_eq!(by_player.total, 1);
        assert_eq!(by_player.games.len(), 1);
        assert_eq!(by_player.games[0].id, game_a.to_string());

        let by_id = list_games_with_conn(&database.connection, game_a.to_string(), 0)
            .await
            .expect("recherche identifiant impossible");
        assert_eq!(by_id.total, 1);
        assert_eq!(by_id.games.len(), 1);
        assert_eq!(by_id.games[0].id, game_a.to_string());

        database.cleanup().await;
    }

    #[tokio::test]
    async fn moderation_change_username_reports_duplicate_friendly() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor = load_actor(&database, "rename-actor").await;
        let _first = seed_user(&database, "Jean Dupont", None, UserRole::User).await;
        let target_id = seed_user(&database, "rename-target", None, UserRole::User).await;

        let result = change_username_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            "  Jean@@Dupont  ".to_string(),
        )
        .await
        .expect("changement de nom impossible");
        assert_eq!(
            result,
            Err("Ce nom d'utilisateur est déjà utilisé".to_string())
        );

        database.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn moderation_change_username_reports_update_time_unique_conflict() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor = load_actor(&database, "rename-update-actor").await;
        let target_id = seed_user(&database, "rename-update-target", None, UserRole::User).await;

        // Bloque la mise à jour de la cible après le pré-contrôle de disponibilité,
        // puis insère un concurrent avec le nom demandé.
        let monitor = database
            .connection
            .begin()
            .await
            .expect("transaction témoin");
        user::Entity::find_by_id(target_id)
            .lock_exclusive()
            .one(&monitor)
            .await
            .expect("verrouillage témoin impossible")
            .expect("cible présente");
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let change_db = database.connection.clone();
        let change_actor = actor.clone();
        let change_barrier = barrier.clone();
        let change = tokio::spawn(async move {
            change_barrier.wait().await;
            change_username_with_db(
                &change_db,
                &change_actor,
                target_id.to_string(),
                "Course Cible".to_string(),
            )
            .await
        });
        barrier.wait().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _competitor = seed_user(&database, "Course Cible", None, UserRole::User).await;
        monitor
            .rollback()
            .await
            .expect("libération du verrou témoin");

        let result = change.await.expect("tâche").expect("appel impossible");
        assert_eq!(
            result,
            Err("Ce nom d'utilisateur est déjà utilisé".to_string())
        );

        database.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_change_username_audits_are_serialized() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor = load_actor(&database, "rename-chain-actor").await;
        let target_id = seed_user(&database, "rename-chain-target", None, UserRole::User).await;

        let monitor = database
            .connection
            .begin()
            .await
            .expect("transaction témoin");
        user::Entity::find_by_id(target_id)
            .lock_exclusive()
            .one(&monitor)
            .await
            .expect("verrouillage témoin impossible")
            .expect("cible présente");
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(3));

        let first_db = database.connection.clone();
        let first_actor = actor.clone();
        let first_barrier = barrier.clone();
        let first = tokio::spawn(async move {
            first_barrier.wait().await;
            change_username_with_db(
                &first_db,
                &first_actor,
                target_id.to_string(),
                "alpha-rename".to_string(),
            )
            .await
        });
        let second_db = database.connection.clone();
        let second_actor = actor;
        let second_barrier = barrier.clone();
        let second = tokio::spawn(async move {
            second_barrier.wait().await;
            change_username_with_db(
                &second_db,
                &second_actor,
                target_id.to_string(),
                "beta-rename".to_string(),
            )
            .await
        });
        barrier.wait().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        monitor
            .rollback()
            .await
            .expect("libération du verrou témoin");

        assert_eq!(
            first.await.expect("tâche 1").expect("appel 1"),
            Ok("alpha-rename".to_string())
        );
        assert_eq!(
            second.await.expect("tâche 2").expect("appel 2"),
            Ok("beta-rename".to_string())
        );

        let mut details: Vec<String> = audit_log::Entity::find()
            .filter(audit_log::Column::Action.eq("change_username"))
            .all(&database.connection)
            .await
            .expect("lecture de l'audit impossible")
            .into_iter()
            .map(|log| log.details)
            .collect();
        details.sort();
        let mut alpha_then_beta = vec![
            "Nom « rename-chain-target » → « alpha-rename »".to_string(),
            "Nom « alpha-rename » → « beta-rename »".to_string(),
        ];
        alpha_then_beta.sort();
        let mut beta_then_alpha = vec![
            "Nom « rename-chain-target » → « beta-rename »".to_string(),
            "Nom « beta-rename » → « alpha-rename »".to_string(),
        ];
        beta_then_alpha.sort();
        assert!(
            details == alpha_then_beta || details == beta_then_alpha,
            "transitions d'audit non sérialisées : {details:?}"
        );

        database.cleanup().await;
    }
}
