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
        moderation::{
            ActivityEntry, IssuedTemporaryPassword, ModerationUserDetail, ModerationUserPage,
            UserStatsUpdate,
        },
        types::UserStatus,
    },
    server::{
        audit,
        auth::credentials,
        db,
        entities::{activity_log, session, user, user_cred},
    },
};

use super::{
    activity_label, audit_label, finish_transaction, games::games_for_user,
    generate_temporary_password, invalid_id, not_found, summary,
};

const USER_PAGE_SIZE: u64 = 20;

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
    timeline.truncate(super::TIMELINE_LIMIT);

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
    finish_transaction("moderation::update_stats", transaction, outcome).await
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
    finish_transaction("moderation::change_username", transaction, outcome).await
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
            if let Err(rollback_error) = transaction.rollback().await {
                warn!(
                    operation = "moderation::reset_password",
                    cause = %crate::server::error::describe_db_error(&rollback_error),
                    "MODÉRATION : échec du rollback de la réinitialisation de mot de passe"
                );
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

#[derive(FromQueryResult)]
struct AuditRow {
    actor_username: String,
    action: String,
    details: String,
    created_at: i64,
}
