//! Classement, recherche et rang des joueurs.

use dioxus::server::ServerFnError;
use sea_orm::{
    ColumnTrait, DbBackend, EntityTrait, FromQueryResult, PaginatorTrait, QueryFilter, QueryOrder,
    QuerySelect, Statement,
};

use crate::{
    api::db::global::{LeaderboardSortMethod, LeaderboardUserCard, UserSearchItem},
    server::{
        db::{db_err, escape_like, get, validate_page, validate_search_query},
        entities::user,
    },
};

const USER_PAGE_SIZE: u64 = 8;

/// Parle avec la base de données et récupère les infos sur les utilisateurs.
pub async fn get_leaderboard_cards(
    search_query: String,
    sort_method: LeaderboardSortMethod,
    current_page: u64,
) -> Result<Vec<LeaderboardUserCard>, ServerFnError> {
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
        SELECT * FROM ranked_users
        WHERE ($1 = '' OR username ILIKE $2)
        ORDER BY {sort_clause}
        LIMIT $3 OFFSET $4
        "#
    );

    let pattern = format!("%{}%", escape_like(&search_query));
    let offset = current_page.saturating_mul(USER_PAGE_SIZE) as i64;

    let rows = LeaderboardRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        sql,
        [
            search_query.into(),
            pattern.into(),
            (USER_PAGE_SIZE as i64).into(),
            offset.into(),
        ],
    ))
    .all(get().await?)
    .await
    .map_err(db_err)?;

    Ok(rows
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
        .collect())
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
}

/// Recherche un utilisateur dans la base de données.
/// Retourne une liste de `USER_PAGE_SIZE` utilisateurs qui correspondent à la recherche.
pub async fn search_user(search_query: &str) -> Result<Vec<UserSearchItem>, ServerFnError> {
    validate_search_query(search_query)?;
    let pattern = format!("%{}%", escape_like(search_query));

    let rows = user::Entity::find()
        .select_only()
        .column(user::Column::Username)
        .column(user::Column::Elo)
        .filter(user::Column::Username.ilike(pattern))
        .order_by_desc(user::Column::Elo)
        .limit(USER_PAGE_SIZE)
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
pub async fn get_elo_rank(elo: u64) -> Result<u64, ServerFnError> {
    let higher_count = user::Entity::find()
        .filter(user::Column::Elo.gt(elo as i64))
        .count(get().await?)
        .await
        .map_err(db_err)?;

    Ok(higher_count + 1)
}
