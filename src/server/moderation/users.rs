use dioxus::logger::tracing::warn;
use sea_orm::{
    sea_query::{LockType, Value},
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction,
    DbBackend, EntityTrait, FromQueryResult, QueryFilter, QueryOrder, QuerySelect, Set, Statement,
    TransactionTrait,
};
use uuid::Uuid;

use crate::{
    api::{
        error::AppError,
        moderation::{
            ActivityEntry, IssuedTemporaryPassword, ModerationUserDetail, ModerationUserSummary,
            UserStatsUpdate, MODERATION_USER_PAGE_SIZE,
        },
        pagination::Page,
        types::UserStatus,
        validation::{validate_page, validate_search_query},
    },
    server::{
        audit,
        auth::credentials,
        db,
        entities::{activity_log, session, user, user_cred},
    },
};

use super::{
    activity_label, audit_label, conflict, finish_transaction, games::games_for_user,
    generate_temporary_password, invalid_user_id, not_found, summary, validation,
};

/// Liste paginée des utilisateurs, avec recherche nom/email et filtre d'état.
pub async fn list_users(
    _actor: &user::Model,
    search: String,
    status: Option<UserStatus>,
    page: u64,
) -> Result<Page<ModerationUserSummary>, AppError> {
    let search = search.trim();
    validate_search_query(search)?;
    validate_page(page)?;
    let conn = db::get().await?;
    let pattern = format!("%{}%", db::escape_like(search));
    let offset = page.saturating_mul(MODERATION_USER_PAGE_SIZE) as i64;

    // Le filtre d'état n'est ajouté que lorsqu'il est demandé : un
    // `($3::text IS NULL OR status = $3)` ne serait pas indexable avec un plan
    // générique PostgreSQL (`users_status_idx`).
    let mut page_values: Vec<Value> = vec![search.to_string().into(), pattern.clone().into()];
    let status_filter = match status {
        Some(status) => {
            page_values.push(status.into());
            " AND status = $3"
        }
        None => "",
    };
    let limit_param = page_values.len() + 1;
    let offset_param = page_values.len() + 2;
    page_values.push((MODERATION_USER_PAGE_SIZE as i64).into());
    page_values.push(offset.into());
    let page_sql = format!(
        r#"
        WITH ranked_users AS (
            SELECT
                id,
                email,
                username,
                member_since,
                elo,
                best_elo,
                games_played,
                games_won,
                role,
                status,
                suspended_until,
                status_reason,
                moderated_at,
                moderated_by,
                show_game_history,
                RANK() OVER (ORDER BY elo DESC) AS rank
            FROM users
        )
        SELECT *, COUNT(*) OVER () AS total
        FROM ranked_users
        WHERE ($1 = '' OR username ILIKE $2 OR email ILIKE $2){status_filter}
        ORDER BY member_since DESC, username ASC
        LIMIT ${limit_param} OFFSET ${offset_param}
        "#
    );

    let rows = UserListRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        page_sql,
        page_values,
    ))
    .all(conn)
    .await
    .map_err(db::db_err)?;

    // `COUNT(*) OVER ()` est calculé dans la même requête (même instantané
    // PostgreSQL) que les lignes de la page : `total` et `items` restent
    // cohérents. Le COUNT séparé n'est exécuté que pour une page vide (page
    // hors bornes ou résultat vide) afin de renvoyer le total réel.
    let total = match rows.first() {
        Some(row) => row.total.max(0) as u64,
        None => {
            let mut count_values: Vec<Value> = vec![search.to_string().into(), pattern.into()];
            let status_filter = match status {
                Some(status) => {
                    count_values.push(status.into());
                    " AND status = $3"
                }
                None => "",
            };
            let count_sql = format!(
                r#"
                SELECT COUNT(*) AS total
                FROM users
                WHERE ($1 = '' OR username ILIKE $2 OR email ILIKE $2){status_filter}
                "#
            );
            let total_row = conn
                .query_one_raw(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    count_sql,
                    count_values,
                ))
                .await
                .map_err(db::db_err)?;
            match total_row {
                Some(row) => row.try_get::<i64>("", "total").map_err(db::db_err)?.max(0) as u64,
                None => 0,
            }
        }
    };

    let items = rows
        .into_iter()
        .map(|row| {
            let mut item = summary(&row.user);
            item.rank = Some(row.rank.max(1) as u64);
            item
        })
        .collect();
    Ok(Page::new(items, page, total))
}

/// Détail complet d'un utilisateur : profil, activité et parties.
pub async fn get_user_detail(
    actor: &user::Model,
    user_id: String,
) -> Result<ModerationUserDetail, AppError> {
    let user_id = Uuid::parse_str(&user_id).map_err(|_| invalid_user_id())?;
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
) -> Result<(), AppError> {
    let db = db::get().await?;
    update_stats_with_db(db, actor, user_id, update).await
}

/// Variante explicite de `update_stats` sur une connexion fournie.
pub(crate) async fn update_stats_with_db(
    db: &DatabaseConnection,
    actor: &user::Model,
    user_id: String,
    update: UserStatsUpdate,
) -> Result<(), AppError> {
    let Ok(user_id) = Uuid::parse_str(&user_id) else {
        return Err(invalid_user_id());
    };

    if update.elo < 0 {
        return Err(validation("L'Elo ne peut pas être négatif"));
    }
    if update.games_played < 0 {
        return Err(validation(
            "Le nombre de parties jouées ne peut pas être négatif",
        ));
    }
    if update.games_won < 0 || update.games_won > update.games_played {
        return Err(validation(
            "Le nombre de victoires doit être compris entre 0 et le nombre de parties jouées",
        ));
    }
    if update.best_elo < update.elo {
        return Err(validation(
            "Le record d'Elo doit être supérieur ou égal à l'Elo actuel",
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
) -> Result<(), AppError> {
    // `FOR NO KEY UPDATE` sérialise les modifications tout en restant
    // compatible avec le `FOR KEY SHARE` des clés étrangères (`audit_logs`),
    // évitant un interblocage entre deux mises à jour réciproques.
    let Some(target) = user::Entity::find_by_id(user_id)
        .lock(LockType::NoKeyUpdate)
        .one(transaction)
        .await
        .map_err(db::db_err)?
    else {
        return Err(not_found("Utilisateur introuvable"));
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

    Ok(())
}

/// Active ou masque l'historique des parties d'un joueur pour les autres joueurs.
pub async fn set_game_history_visibility(
    actor: &user::Model,
    user_id: String,
    visible: bool,
) -> Result<(), AppError> {
    let db = db::get().await?;
    set_game_history_visibility_with_db(db, actor, user_id, visible).await
}

/// Variante explicite de `set_game_history_visibility` sur une connexion fournie.
pub(crate) async fn set_game_history_visibility_with_db(
    db: &DatabaseConnection,
    actor: &user::Model,
    user_id: String,
    visible: bool,
) -> Result<(), AppError> {
    let Ok(user_id) = Uuid::parse_str(&user_id) else {
        return Err(invalid_user_id());
    };

    let transaction = db.begin().await.map_err(db::db_err)?;
    let outcome = set_game_history_visibility_in_tx(&transaction, actor, user_id, visible).await;
    finish_transaction(
        "moderation::set_game_history_visibility",
        transaction,
        outcome,
    )
    .await
}

async fn set_game_history_visibility_in_tx(
    transaction: &DatabaseTransaction,
    actor: &user::Model,
    user_id: Uuid,
    visible: bool,
) -> Result<(), AppError> {
    let Some(target) = user::Entity::find_by_id(user_id)
        .lock(LockType::NoKeyUpdate)
        .one(transaction)
        .await
        .map_err(db::db_err)?
    else {
        return Err(not_found("Utilisateur introuvable"));
    };

    if target.show_game_history == visible {
        return Ok(());
    }

    user::ActiveModel {
        id: Set(user_id),
        show_game_history: Set(visible),
        ..Default::default()
    }
    .update(transaction)
    .await
    .map_err(db::db_err)?;

    let details = if visible {
        "Parties visibles pour les autres joueurs"
    } else {
        "Parties masquées pour les autres joueurs"
    };
    audit::record_audit(
        transaction,
        actor,
        "set_game_history_visibility",
        Some(user_id),
        Some(target.username),
        None,
        details.to_string(),
    )
    .await
}

/// Force le nom d'utilisateur, sans demander son mot de passe à la cible.
pub async fn change_username(
    actor: &user::Model,
    user_id: String,
    new_username: String,
) -> Result<String, AppError> {
    let db = db::get().await?;
    change_username_with_db(db, actor, user_id, new_username).await
}

/// Variante explicite de `change_username` sur une connexion fournie.
pub(crate) async fn change_username_with_db(
    db: &DatabaseConnection,
    actor: &user::Model,
    user_id: String,
    new_username: String,
) -> Result<String, AppError> {
    let Ok(user_id) = Uuid::parse_str(&user_id) else {
        return Err(invalid_user_id());
    };
    let trimmed =
        crate::server::auth::account::check_username_validity_with_conn(db, &new_username, user_id)
            .await?;

    let transaction = db.begin().await.map_err(db::db_err)?;
    let outcome = change_username_in_tx(&transaction, actor, user_id, trimmed).await;
    finish_transaction("moderation::change_username", transaction, outcome).await
}

async fn change_username_in_tx(
    transaction: &DatabaseTransaction,
    actor: &user::Model,
    user_id: Uuid,
    trimmed: String,
) -> Result<String, AppError> {
    // `FOR NO KEY UPDATE` fige le nom lu pour l'audit et reste compatible avec
    // les `FOR KEY SHARE` des clés étrangères (`audit_logs`).
    let Some(target) = user::Entity::find_by_id(user_id)
        .lock(LockType::NoKeyUpdate)
        .one(transaction)
        .await
        .map_err(db::db_err)?
    else {
        return Err(not_found("Utilisateur introuvable"));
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
            return Err(conflict("Ce nom d'utilisateur est déjà utilisé"));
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

    Ok(trimmed)
}

/// Réinitialise le mot de passe d'un utilisateur avec un mot de passe temporaire.
///
/// Le mot de passe en clair est renvoyé une seule fois à l'administrateur et
/// n'est jamais journalisé ni audité. Les sessions ouvertes sont fermées et
/// l'utilisateur devra définir un nouveau mot de passe à la prochaine connexion.
pub async fn reset_password(
    actor: &user::Model,
    user_id: String,
) -> Result<IssuedTemporaryPassword, AppError> {
    let db = db::get().await?;
    reset_password_with_db(db, actor, user_id).await
}

pub(crate) async fn reset_password_with_db(
    db: &DatabaseConnection,
    actor: &user::Model,
    user_id: String,
) -> Result<IssuedTemporaryPassword, AppError> {
    let Ok(user_id) = Uuid::parse_str(&user_id) else {
        return Err(invalid_user_id());
    };

    // Vérifie l'existence de la cible avant de générer et hacher le mot de passe
    // temporaire (Argon2 coûteux).
    if user::Entity::find_by_id(user_id)
        .one(db)
        .await
        .map_err(db::db_err)?
        .is_none()
    {
        return Err(not_found("Utilisateur introuvable"));
    }

    let temporary_password = generate_temporary_password();
    let password_hash = credentials::create_hash(&temporary_password).await?;
    let transaction = db.begin().await.map_err(db::db_err)?;
    let outcome = reset_password_in_tx(&transaction, actor, user_id, &password_hash).await;

    match outcome {
        Ok(()) => {
            transaction.commit().await.map_err(db::db_err)?;
            Ok(IssuedTemporaryPassword { temporary_password })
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
) -> Result<(), AppError> {
    let Some(target) = user::Entity::find_by_id(user_id)
        .one(transaction)
        .await
        .map_err(db::db_err)?
    else {
        return Err(not_found("Utilisateur introuvable"));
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

    Ok(())
}

#[derive(FromQueryResult)]
struct UserListRow {
    #[sea_orm(nested)]
    user: user::Model,
    rank: i64,
    total: i64,
}

#[derive(FromQueryResult)]
struct AuditRow {
    actor_username: String,
    action: String,
    details: String,
    created_at: i64,
}
