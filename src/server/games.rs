//! Requêtes et mutations liées aux parties et au calcul de l'Elo.

use std::collections::HashMap;

use dioxus::logger::tracing::warn;
use sea_orm::{
    sea_query::LockType, ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction,
    DbBackend, EntityTrait, FromQueryResult, JoinType, QueryFilter, QueryOrder, QuerySelect,
    RelationTrait, Set, Statement, TransactionTrait,
};
use uuid::Uuid;

use crate::{
    api::{
        db::{
            current_user::{GameHistorySortMethod, GameSearchItem, GAME_HISTORY_PAGE_SIZE},
            global::{GameSendItem, PlayerGameLog},
        },
        error::AppError,
        pagination::Page,
        validation::{self, validate_page, validate_search_query, validate_username},
    },
    server::{
        db::{db_err, escape_like, get},
        elo::{self, UserWithElo},
        entities::{game, game_player, user},
        utils,
    },
};

const GAME_REGISTRY_COOLDOWN: u64 = 15 * 60;

/// Enregistre une partie dans la base de données.
pub async fn register_game(user_id: Uuid, sent_game: GameSendItem) -> Result<(), AppError> {
    let db = get().await?;
    register_game_with_db(db, user_id, sent_game).await
}

/// Variante explicite de `register_game` sur une connexion fournie.
///
/// Le contrôle de cooldown, la lecture verrouillée des participants et le
/// calcul Elo se font dans la même transaction : deux parties concurrentes du
/// même joueur ne peuvent pas contourner le cooldown et partagent un état Elo
/// sérialisé.
pub(crate) async fn register_game_with_db(
    db: &DatabaseConnection,
    user_id: Uuid,
    sent_game: GameSendItem,
) -> Result<(), AppError> {
    validation::verify_game(&sent_game)?;

    let transaction = db.begin().await.map_err(db_err)?;
    let outcome = register_game_in_tx(&transaction, user_id, sent_game).await;

    match outcome {
        Ok(()) => {
            transaction.commit().await.map_err(db_err)?;
            Ok(())
        }
        Err(error) => {
            if let Err(rollback_error) = transaction.rollback().await {
                warn!(
                    operation = "games::register_game",
                    cause = %crate::server::error::describe_db_error(&rollback_error),
                    "Partie : échec du rollback de l'enregistrement"
                );
            }
            Err(error)
        }
    }
}

async fn register_game_in_tx(
    transaction: &DatabaseTransaction,
    user_id: Uuid,
    sent_game: GameSendItem,
) -> Result<(), AppError> {
    if let Some(recent_game) = get_recent_game_with_conn(transaction, user_id).await? {
        return Err(AppError::Conflict {
            message: cooldown_message(&recent_game),
        });
    }

    // Refuse un appelant qui ne joue pas avant de verrouiller des lignes
    // utilisateurs arbitraires.
    let caller_is_player = user::Entity::find_by_id(user_id)
        .one(transaction)
        .await
        .map_err(db_err)?
        .is_some_and(|caller| {
            sent_game
                .left_team
                .iter()
                .chain(sent_game.right_team.iter())
                .any(|name| name == &caller.username)
        });
    if !caller_is_player {
        return Err(AppError::Validation {
            field: None,
            message: "L'utilisateur entrant la partie doit jouer".to_string(),
        });
    }

    let left_score = sent_game.left_score;
    let right_score = sent_game.right_score;
    let [left_team_users, right_team_users] =
        map_usernames_locked(transaction, sent_game.left_team, sent_game.right_team).await?;

    // Re-contrôle après verrouillage des participants : une partie concurrente
    // du même utilisateur a pu être validée pendant l'attente du verrou.
    if let Some(recent_game) = get_recent_game_with_conn(transaction, user_id).await? {
        return Err(AppError::Conflict {
            message: cooldown_message(&recent_game),
        });
    }

    if !left_team_users.iter().any(|user| user.id == user_id)
        && !right_team_users.iter().any(|user| user.id == user_id)
    {
        return Err(AppError::Validation {
            field: None,
            message: "L'utilisateur entrant la partie doit jouer".to_string(),
        });
    }

    let updates = elo::compute_changes(left_score, right_score, left_team_users, right_team_users);

    let game_id = Uuid::now_v7();
    let won_score = left_score.max(right_score);
    let lost_score = left_score.min(right_score);
    let played_at = utils::current_time_secs();
    let game = game::ActiveModel {
        id: Set(game_id),
        won_score: Set(won_score as i64),
        lost_score: Set(lost_score as i64),
        recorded_by: Set(user_id),
        played_at: Set(played_at as i64),
    };

    game::Entity::insert(game)
        .exec(transaction)
        .await
        .map_err(db_err)?;

    game_player::Entity::insert_many(updates.iter().map(|update| game_player::ActiveModel {
        game_id: Set(game_id),
        user_id: Set(update.id),
        elo_change: Set(update.elo_change),
        won: Set(update.won),
    }))
    .exec(transaction)
    .await
    .map_err(db_err)?;

    for update in &updates {
        transaction
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                r#"
                UPDATE users
                SET elo = GREATEST(0, elo + $1),
                    games_played = games_played + 1,
                    games_won = games_won + $2
                WHERE id = $3
                "#,
                [
                    update.elo_change.into(),
                    i64::from(update.won).into(),
                    update.id.into(),
                ],
            ))
            .await
            .map_err(db_err)?;
    }

    Ok(())
}

fn cooldown_message(recent_game: &game::Model) -> String {
    let remaining_secs = (recent_game.played_at as u64 + GAME_REGISTRY_COOLDOWN)
        .saturating_sub(utils::current_time_secs());
    format!(
        "Tu pourras entrer une nouvelle partie dans {:02}:{:02}",
        remaining_secs / 60,
        remaining_secs % 60
    )
}

/// Vérifie si un utilisateur a rentré une partie récemment, pour éviter les spams.
async fn get_recent_game_with_conn(
    conn: &impl ConnectionTrait,
    user_id: Uuid,
) -> Result<Option<game::Model>, AppError> {
    let cutoff_time = utils::current_time_secs().saturating_sub(GAME_REGISTRY_COOLDOWN) as i64;

    game::Entity::find()
        .join(JoinType::InnerJoin, game::Relation::GamePlayer.def())
        .filter(game_player::Column::UserId.eq(user_id))
        .filter(game::Column::PlayedAt.gte(cutoff_time))
        .order_by_desc(game::Column::PlayedAt)
        .one(conn)
        .await
        .map_err(db_err)
}

/// Variante explicite de `map_usernames` sur une connexion fournie.
pub(crate) async fn map_usernames_with_conn(
    conn: &impl ConnectionTrait,
    left_team: Vec<String>,
    right_team: Vec<String>,
) -> Result<[Vec<UserWithElo>; 2], AppError> {
    let usernames: Vec<String> = left_team.iter().chain(right_team.iter()).cloned().collect();

    let users = user::Entity::find()
        .filter(user::Column::Username.is_in(usernames))
        .all(conn)
        .await
        .map_err(db_err)?;

    split_teams(left_team, right_team, users)
}

/// Variante verrouillée de `map_usernames` pour `register_game` : verrouille
/// les lignes utilisateurs en ordre d'identifiant croissant pour éviter les
/// interblocages et lit l'Elo depuis l'état verrouillé. `FOR NO KEY UPDATE`
/// sérialise les modifications tout en restant compatible avec le
/// `FOR KEY SHARE` des clés étrangères (`audit_logs`).
async fn map_usernames_locked(
    transaction: &DatabaseTransaction,
    left_team: Vec<String>,
    right_team: Vec<String>,
) -> Result<[Vec<UserWithElo>; 2], AppError> {
    let usernames: Vec<String> = left_team.iter().chain(right_team.iter()).cloned().collect();

    let users = user::Entity::find()
        .filter(user::Column::Username.is_in(usernames))
        .order_by_asc(user::Column::Id)
        .lock(LockType::NoKeyUpdate)
        .all(transaction)
        .await
        .map_err(db_err)?;

    split_teams(left_team, right_team, users)
}

pub(crate) fn split_teams(
    left_team: Vec<String>,
    right_team: Vec<String>,
    users: Vec<user::Model>,
) -> Result<[Vec<UserWithElo>; 2], AppError> {
    let mut users_by_name: HashMap<String, UserWithElo> = users
        .into_iter()
        .map(|user| {
            (
                user.username,
                UserWithElo {
                    id: user.id,
                    elo: user.elo.max(0) as u64,
                    games_played: user.games_played.max(0) as u64,
                },
            )
        })
        .collect();

    let take_team = |names: Vec<String>, users_by_name: &mut HashMap<String, UserWithElo>| {
        names
            .into_iter()
            .map(|name| users_by_name.remove(&name))
            .collect::<Option<Vec<_>>>()
    };

    let Some(left_team_users) = take_team(left_team, &mut users_by_name) else {
        return Err(AppError::NotFound {
            message: "Un ou plusieurs joueurs n'existent pas dans la base de données".to_string(),
        });
    };
    let Some(right_team_users) = take_team(right_team, &mut users_by_name) else {
        return Err(AppError::NotFound {
            message: "Un ou plusieurs joueurs n'existent pas dans la base de données".to_string(),
        });
    };

    Ok([left_team_users, right_team_users])
}

/// Récupère l'historique des parties d'un utilisateur.
pub async fn get_game_history(
    user_id: Uuid,
    search_query: String,
    sort_method: GameHistorySortMethod,
    current_page: u64,
) -> Result<Page<GameSearchItem>, AppError> {
    let db = get().await?;
    get_game_history_with_conn(db, user_id, search_query, sort_method, current_page).await
}

/// Récupère l'historique visible des parties d'un joueur à partir de son nom d'utilisateur.
pub async fn get_public_game_history(
    viewer_id: Uuid,
    username: &str,
    current_page: u64,
) -> Result<Page<GameSearchItem>, AppError> {
    get_public_game_history_with_conn(get().await?, viewer_id, username, current_page).await
}

/// Variante explicite de `get_public_game_history` sur une connexion fournie.
pub(crate) async fn get_public_game_history_with_conn(
    conn: &impl ConnectionTrait,
    viewer_id: Uuid,
    username: &str,
    current_page: u64,
) -> Result<Page<GameSearchItem>, AppError> {
    // Valide la forme sans remplacer la valeur exacte stockée en base.
    let _ = validate_username(username)?;
    validate_page(current_page)?;

    let user = user::Entity::find()
        .filter(user::Column::Username.eq(username))
        .one(conn)
        .await
        .map_err(db_err)?
        .ok_or_else(|| AppError::NotFound {
            message: "Utilisateur introuvable".to_string(),
        })?;

    if !user.show_game_history && user.id != viewer_id {
        return Ok(Page::new(Vec::new(), current_page, 0));
    }

    get_game_history_with_conn(
        conn,
        user.id,
        String::new(),
        GameHistorySortMethod::MostRecent,
        current_page,
    )
    .await
}

/// Variante explicite de `get_game_history` sur une connexion fournie.
pub(crate) async fn get_game_history_with_conn(
    conn: &impl ConnectionTrait,
    user_id: Uuid,
    search_query: String,
    sort_method: GameHistorySortMethod,
    current_page: u64,
) -> Result<Page<GameSearchItem>, AppError> {
    let search_query = search_query.trim();
    validate_search_query(search_query)?;
    validate_page(current_page)?;
    let offset = current_page.saturating_mul(GAME_HISTORY_PAGE_SIZE) as i64;
    let pattern = format!("%{}%", escape_like(search_query));

    let sort_clause = match sort_method {
        GameHistorySortMethod::MostRecent => "g.played_at DESC, g.id DESC",
        GameHistorySortMethod::MostAncient => "g.played_at ASC, g.id ASC",
        GameHistorySortMethod::MostEloGained => "gp.elo_change DESC, g.played_at DESC, g.id DESC",
        GameHistorySortMethod::LeastEloGained => "gp.elo_change ASC, g.played_at DESC, g.id DESC",
    };
    let sql = format!(
        r#"
        SELECT
            g.id,
            gp.elo_change,
            g.won_score,
            g.lost_score,
            g.played_at,
            COUNT(*) OVER () AS total
        FROM games g
        JOIN game_players gp ON gp.game_id = g.id
        WHERE gp.user_id = $1
            AND (
                $2 = ''
                OR EXISTS (
                    SELECT 1
                    FROM game_players fgp
                    JOIN users fu ON fu.id = fgp.user_id
                    WHERE fgp.game_id = g.id AND fu.username ILIKE $3
                )
            )
        ORDER BY {sort_clause}
        LIMIT $4 OFFSET $5
        "#
    );

    let games = GameHistoryRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        sql,
        [
            user_id.into(),
            search_query.to_string().into(),
            pattern.clone().into(),
            (GAME_HISTORY_PAGE_SIZE as i64).into(),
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
    if games.is_empty() {
        let total_row = conn
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                r#"
                SELECT COUNT(*) AS total
                FROM games g
                JOIN game_players gp ON gp.game_id = g.id
                WHERE gp.user_id = $1
                    AND (
                        $2 = ''
                        OR EXISTS (
                            SELECT 1
                            FROM game_players fgp
                            JOIN users fu ON fu.id = fgp.user_id
                            WHERE fgp.game_id = g.id AND fu.username ILIKE $3
                        )
                    )
                "#,
                [
                    user_id.into(),
                    search_query.to_string().into(),
                    pattern.into(),
                ],
            ))
            .await
            .map_err(db_err)?;
        let total = match total_row {
            Some(row) => row.try_get::<i64>("", "total").map_err(db_err)?.max(0) as u64,
            None => 0,
        };
        return Ok(Page::new(Vec::new(), current_page, total));
    }

    let total = games[0].total.max(0) as u64;
    let game_ids: Vec<Uuid> = games.iter().map(|game| game.id).collect();
    let participants = game_player::Entity::find()
        .select_only()
        .column(game_player::Column::GameId)
        .column(game_player::Column::EloChange)
        .column(game_player::Column::Won)
        .column_as(user::Column::Id, "user_id")
        .column_as(user::Column::Username, "username")
        .column_as(user::Column::Elo, "elo")
        .join(JoinType::InnerJoin, game_player::Relation::User.def())
        .filter(game_player::Column::GameId.is_in(game_ids))
        .into_tuple::<(Uuid, i64, bool, Uuid, String, i64)>()
        .all(conn)
        .await
        .map_err(db_err)?;

    let mut players_by_game: HashMap<Uuid, (Vec<PlayerGameLog>, Vec<PlayerGameLog>)> =
        HashMap::new();

    for (game_id, elo_change, won, _user_id, username, _elo) in participants {
        let player = PlayerGameLog {
            username,
            elo_change,
        };
        let entry = players_by_game.entry(game_id).or_default();
        if won {
            entry.0.push(player);
        } else {
            entry.1.push(player);
        }
    }

    let items = games
        .into_iter()
        .map(|game| {
            let (mut won_players, mut lost_players) =
                players_by_game.remove(&game.id).unwrap_or_default();
            won_players.sort_by(|a, b| a.username.cmp(&b.username));
            lost_players.sort_by(|a, b| a.username.cmp(&b.username));

            GameSearchItem {
                elo_change: game.elo_change,
                won_score: game.won_score.max(0) as u64,
                lost_score: game.lost_score.max(0) as u64,
                won_players,
                lost_players,
                played_at: game.played_at.max(0) as u64,
            }
        })
        .collect();

    Ok(Page::new(items, current_page, total))
}

#[derive(FromQueryResult)]
struct GameHistoryRow {
    id: Uuid,
    elo_change: i64,
    won_score: i64,
    lost_score: i64,
    played_at: i64,
    total: i64,
}
