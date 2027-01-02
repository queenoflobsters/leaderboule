use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};

use crate::{
    api::{
        error::AppError,
        moderation::{AuditEntry, MODERATION_AUDIT_PAGE_SIZE},
        pagination::Page,
        validation::validate_page,
    },
    server::{
        db,
        entities::{audit_log, user},
    },
};

use super::audit_label;

/// Dernières actions de modération, pour le tableau de bord.
pub async fn recent_audit(actor: &user::Model, page: u64) -> Result<Page<AuditEntry>, AppError> {
    let conn = db::get().await?;
    recent_audit_with_conn(conn, actor, page).await
}

/// Variante explicite de `recent_audit` sur une connexion fournie.
pub(crate) async fn recent_audit_with_conn(
    conn: &impl ConnectionTrait,
    _actor: &user::Model,
    page: u64,
) -> Result<Page<AuditEntry>, AppError> {
    validate_page(page)?;
    let offset = page.saturating_mul(MODERATION_AUDIT_PAGE_SIZE) as i64;

    let rows = AuditPageRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r#"
        SELECT
            id,
            actor_id,
            actor_username,
            target_user_id,
            target_username,
            target_game_id,
            action,
            details,
            created_at,
            COUNT(*) OVER () AS total
        FROM audit_logs
        ORDER BY created_at DESC, id DESC
        LIMIT $1 OFFSET $2
        "#,
        [(MODERATION_AUDIT_PAGE_SIZE as i64).into(), offset.into()],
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
            let total_row = conn
                .query_one_raw(Statement::from_string(
                    DbBackend::Postgres,
                    "SELECT COUNT(*) AS total FROM audit_logs".to_string(),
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
            let log = row.log;
            AuditEntry {
                id: log.id.to_string(),
                actor_username: log.actor_username,
                action: audit_label(&log.action).to_string(),
                details: log.details,
                target_username: log.target_username,
                target_game_id: log.target_game_id.map(|id| id.to_string()),
                created_at: log.created_at.max(0) as u64,
            }
        })
        .collect();

    Ok(Page::new(items, page, total))
}

#[derive(FromQueryResult)]
struct AuditPageRow {
    #[sea_orm(nested)]
    log: audit_log::Model,
    total: i64,
}

#[cfg(test)]
mod tests {
    use sea_orm::{ActiveModelTrait, Set};
    use uuid::Uuid;

    use crate::{
        api::types::{UserRole, UserStatus},
        server::{
            entities::{audit_log, user},
            test_support::TestDatabase,
        },
    };

    use super::recent_audit_with_conn;

    fn actor_model() -> user::Model {
        user::Model {
            id: Uuid::now_v7(),
            email: "actor@example.com".to_string(),
            username: "actor".to_string(),
            member_since: 0,
            elo: 400,
            best_elo: 400,
            games_played: 0,
            games_won: 0,
            role: UserRole::Admin,
            status: UserStatus::Active,
            suspended_until: None,
            status_reason: None,
            moderated_at: None,
            moderated_by: None,
            show_game_history: true,
        }
    }

    async fn insert_audit(database: &TestDatabase, id: Uuid, created_at: i64, details: &str) {
        audit_log::ActiveModel {
            id: Set(id),
            actor_id: Set(None),
            actor_username: Set("actor".to_string()),
            target_user_id: Set(None),
            target_username: Set(None),
            target_game_id: Set(None),
            action: Set("set_role".to_string()),
            details: Set(details.to_string()),
            created_at: Set(created_at),
        }
        .insert(&database.connection)
        .await
        .expect("insertion audit de test impossible");
    }

    #[tokio::test]
    async fn recent_audit_totals_and_tiebreaker_are_consistent() {
        let Some(database) = TestDatabase::create_migrated().await else {
            return;
        };
        let actor = actor_model();

        let empty = recent_audit_with_conn(&database.connection, &actor, 0)
            .await
            .expect("audit vide impossible");
        assert!(empty.items.is_empty());
        assert_eq!(empty.total, 0);

        let older = Uuid::from_u128(1);
        let tie_low = Uuid::from_u128(2);
        let tie_high = Uuid::from_u128(3);
        insert_audit(&database, older, 100, "ancien").await;
        insert_audit(&database, tie_low, 200, "égal bas").await;
        insert_audit(&database, tie_high, 200, "égal haut").await;

        let page = recent_audit_with_conn(&database.connection, &actor, 0)
            .await
            .expect("audit page 0 impossible");
        assert_eq!(page.page, 0);
        assert_eq!(page.total, 3);
        assert_eq!(page.items.len(), 3);
        assert_eq!(page.items[0].id, tie_high.to_string());
        assert_eq!(page.items[1].id, tie_low.to_string());
        assert_eq!(page.items[2].id, older.to_string());

        let out_of_range = recent_audit_with_conn(&database.connection, &actor, 99)
            .await
            .expect("audit hors bornes impossible");
        assert!(out_of_range.items.is_empty());
        assert_eq!(out_of_range.total, 3);
        assert_eq!(out_of_range.page, 99);

        database.cleanup().await;
    }
}
