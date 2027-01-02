//! Classement, recherche et rang des joueurs.

use sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, FromQueryResult, PaginatorTrait,
    QueryFilter, QueryOrder, QuerySelect, Statement,
};

use crate::{
    api::{
        db::global::{
            LeaderboardSortMethod, LeaderboardUserCard, PublicUserProfile, UserSearchItem,
            LEADERBOARD_PAGE_SIZE,
        },
        error::AppError,
        pagination::Page,
        validation::{validate_page, validate_search_query, validate_username},
    },
    server::{
        db::{db_err, escape_like, get},
        entities::user,
    },
};

/// Parle avec la base de données et récupère les infos sur les utilisateurs.
pub async fn get_leaderboard_cards(
    search_query: String,
    sort_method: LeaderboardSortMethod,
    current_page: u64,
) -> Result<Page<LeaderboardUserCard>, AppError> {
    let conn = get().await?;
    get_leaderboard_cards_with_conn(conn, search_query, sort_method, current_page).await
}

/// Variante explicite de `get_leaderboard_cards` sur une connexion fournie.
pub(crate) async fn get_leaderboard_cards_with_conn(
    conn: &impl ConnectionTrait,
    search_query: String,
    sort_method: LeaderboardSortMethod,
    current_page: u64,
) -> Result<Page<LeaderboardUserCard>, AppError> {
    validate_search_query(&search_query)?;
    validate_page(current_page)?;

    // Le rang est calculé sur la totalité des joueurs, puis la recherche et la
    // pagination sont appliquées : le classement affiché reste donc global.
    let sort_clause = match sort_method {
        LeaderboardSortMethod::Elo => "elo DESC, games_played DESC",
        LeaderboardSortMethod::GamesPlayed => "games_played DESC, elo DESC",
        LeaderboardSortMethod::GamesWon => "games_won DESC, elo DESC",
        LeaderboardSortMethod::WinRatio => "win_ratio DESC, elo DESC",
    };

    let sql = format!(
        r#"
        WITH ranked_users AS (
            SELECT
                username,
                elo,
                best_elo,
                games_played,
                games_won,
                games_lost,
                win_ratio,
                RANK() OVER (ORDER BY elo DESC) AS rank
            FROM users
        )
        SELECT *, COUNT(*) OVER () AS total FROM ranked_users
        WHERE ($1 = '' OR username ILIKE $2)
        ORDER BY {sort_clause}
        LIMIT $3 OFFSET $4
        "#
    );

    let pattern = format!("%{}%", escape_like(&search_query));
    let offset = current_page.saturating_mul(LEADERBOARD_PAGE_SIZE) as i64;

    let rows = LeaderboardRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        sql,
        [
            search_query.clone().into(),
            pattern.clone().into(),
            (LEADERBOARD_PAGE_SIZE as i64).into(),
            offset.into(),
        ],
    ))
    .all(conn)
    .await
    .map_err(db_err)?;

    // `COUNT(*) OVER ()` est calculé dans la même requête (même instantané
    // PostgreSQL) que les lignes de la page : `total` et `items` restent
    // cohérents. Le COUNT séparé n'est exécuté que pour une page vide (page
    // hors bornes ou résultat vide) afin de renvoyer le total réel.
    let total = match rows.first() {
        Some(row) => row.total.max(0) as u64,
        None => {
            let total_row = if search_query.is_empty() {
                conn.query_one_raw(Statement::from_string(
                    DbBackend::Postgres,
                    "SELECT COUNT(*) AS total FROM users".to_string(),
                ))
                .await
                .map_err(db_err)?
            } else {
                conn.query_one_raw(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "SELECT COUNT(*) AS total FROM users WHERE username ILIKE $1",
                    [pattern.into()],
                ))
                .await
                .map_err(db_err)?
            };
            match total_row {
                Some(row) => row.try_get::<i64>("", "total").map_err(db_err)?.max(0) as u64,
                None => 0,
            }
        }
    };

    let items = rows
        .into_iter()
        .map(|row| LeaderboardUserCard {
            username: row.username,
            elo: row.elo.max(0) as u64,
            best_elo: row.best_elo.max(0) as u64,
            games_played: row.games_played.max(0) as u64,
            games_won: row.games_won.max(0) as u64,
            games_lost: row.games_lost.max(0) as u64,
            win_ratio: row.win_ratio as f32,
            rank: Some(row.rank.max(1) as u64),
        })
        .collect();

    Ok(Page::new(items, current_page, total))
}

#[derive(FromQueryResult)]
struct LeaderboardRow {
    username: String,
    elo: i64,
    best_elo: i64,
    games_played: i64,
    games_won: i64,
    games_lost: i64,
    win_ratio: f64,
    rank: i64,
    total: i64,
}

/// Recherche un utilisateur dans la base de données.
/// Retourne une liste de `LEADERBOARD_PAGE_SIZE` utilisateurs qui correspondent à la recherche.
pub async fn search_user(search_query: &str) -> Result<Vec<UserSearchItem>, AppError> {
    validate_search_query(search_query)?;
    let pattern = format!("%{}%", escape_like(search_query));

    let rows = user::Entity::find()
        .select_only()
        .column(user::Column::Username)
        .column(user::Column::Elo)
        .filter(user::Column::Username.ilike(pattern))
        .order_by_desc(user::Column::Elo)
        .limit(LEADERBOARD_PAGE_SIZE)
        .into_tuple::<(String, i64)>()
        .all(get().await?)
        .await
        .map_err(db_err)?;

    Ok(rows
        .into_iter()
        .map(|(username, elo)| UserSearchItem {
            username,
            elo: elo.max(0) as u64,
        })
        .collect())
}

/// Retourne le classement à partir de l'elo, il n'y a que besoin de l'elo.
pub async fn get_elo_rank(elo: u64) -> Result<u64, AppError> {
    get_elo_rank_with_conn(get().await?, elo).await
}

/// Variante explicite de `get_elo_rank` sur une connexion fournie.
pub(crate) async fn get_elo_rank_with_conn(
    conn: &impl ConnectionTrait,
    elo: u64,
) -> Result<u64, AppError> {
    let higher_count = user::Entity::find()
        .filter(user::Column::Elo.gt(elo as i64))
        .count(conn)
        .await
        .map_err(db_err)?;

    Ok(higher_count + 1)
}

/// Récupère le profil public d'un joueur par son nom d'utilisateur exact.
pub async fn get_public_profile(
    viewer_id: uuid::Uuid,
    username: &str,
) -> Result<PublicUserProfile, AppError> {
    get_public_profile_with_conn(get().await?, viewer_id, username).await
}

/// Variante explicite de `get_public_profile` sur une connexion fournie.
pub(crate) async fn get_public_profile_with_conn(
    conn: &impl ConnectionTrait,
    viewer_id: uuid::Uuid,
    username: &str,
) -> Result<PublicUserProfile, AppError> {
    // Valide la forme sans remplacer la valeur exacte stockée en base.
    let _ = validate_username(username)?;

    let user = user::Entity::find()
        .filter(user::Column::Username.eq(username))
        .one(conn)
        .await
        .map_err(db_err)?
        .ok_or_else(|| AppError::NotFound {
            message: "Utilisateur introuvable".to_string(),
        })?;
    let elo = user.elo.max(0) as u64;
    let rank = get_elo_rank_with_conn(conn, elo).await?;
    let games_lost = user.games_lost();
    let win_ratio = user.win_ratio();
    let games_visible = user.show_game_history || user.id == viewer_id;

    Ok(PublicUserProfile {
        username: user.username,
        member_since: user.member_since.max(0) as u64,
        elo,
        best_elo: user.best_elo.max(0) as u64,
        games_played: user.games_played.max(0) as u64,
        games_won: user.games_won.max(0) as u64,
        games_lost,
        win_ratio,
        rank: Some(rank),
        games_visible,
    })
}

#[cfg(test)]
mod tests {
    use sea_orm::{ActiveModelTrait, Set};
    use uuid::Uuid;

    use crate::{
        api::{
            db::global::LeaderboardSortMethod,
            types::{UserRole, UserStatus},
        },
        server::{entities::user, test_support::TestDatabase},
    };

    use super::get_leaderboard_cards_with_conn;

    async fn seed_user(database: &TestDatabase, username: &str, elo: i64) {
        user::ActiveModel {
            id: Set(Uuid::now_v7()),
            email: Set(format!("{username}@example.com")),
            username: Set(username.to_string()),
            member_since: Set(0),
            elo: Set(elo),
            games_played: Set(0),
            games_won: Set(0),
            role: Set(UserRole::User),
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
    }

    #[tokio::test]
    async fn leaderboard_totals_keep_search_and_out_of_range_pages_consistent() {
        let Some(database) = TestDatabase::create_migrated().await else {
            return;
        };
        seed_user(&database, "alice", 500).await;
        seed_user(&database, "alicia", 400).await;
        seed_user(&database, "bob", 300).await;

        let page = get_leaderboard_cards_with_conn(
            &database.connection,
            "ali".to_string(),
            LeaderboardSortMethod::Elo,
            0,
        )
        .await
        .expect("classement filtré impossible");
        assert_eq!(page.page, 0);
        assert_eq!(page.total, 2);
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.items[0].username, "alice");
        assert_eq!(page.items[1].username, "alicia");
        assert_eq!(page.items[0].rank, Some(1));
        assert_eq!(page.items[1].rank, Some(2));

        let all = get_leaderboard_cards_with_conn(
            &database.connection,
            String::new(),
            LeaderboardSortMethod::Elo,
            0,
        )
        .await
        .expect("classement complet impossible");
        assert_eq!(all.total, 3);
        assert_eq!(all.items.len(), 3);

        let out_of_range_search = get_leaderboard_cards_with_conn(
            &database.connection,
            "ali".to_string(),
            LeaderboardSortMethod::Elo,
            99,
        )
        .await
        .expect("classement filtré hors bornes impossible");
        assert!(out_of_range_search.items.is_empty());
        assert_eq!(out_of_range_search.total, 2);
        assert_eq!(out_of_range_search.page, 99);

        let out_of_range_all = get_leaderboard_cards_with_conn(
            &database.connection,
            String::new(),
            LeaderboardSortMethod::Elo,
            99,
        )
        .await
        .expect("classement hors bornes impossible");
        assert!(out_of_range_all.items.is_empty());
        assert_eq!(out_of_range_all.total, 3);
        assert_eq!(out_of_range_all.page, 99);

        database.cleanup().await;
    }
}
