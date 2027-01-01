use std::collections::HashMap;

use sea_orm::{
    sea_query::LockType, ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection,
    DatabaseTransaction, DbBackend, EntityTrait, FromQueryResult, JoinType, QueryFilter,
    QueryOrder, QuerySelect, RelationTrait, Set, Statement, TransactionTrait,
};
use uuid::Uuid;

use crate::{
    api::{
        db::global::GameSendItem,
        error::AppError,
        moderation::{
            GameEditInput, ModerationGamePlayer, ModerationGameSummary, MODERATION_GAME_PAGE_SIZE,
        },
        pagination::Page,
        validation::{validate_edited_game, validate_page, validate_search_query},
    },
    server::{
        audit, db,
        elo::{self, UserWithElo},
        entities::{game, game_player, user},
    },
};

use super::{finish_transaction, invalid_game_id, not_found, validation};

/// Liste paginée des parties, recherche par joueur ou identifiant exact.
pub async fn list_games(
    _actor: &user::Model,
    search: String,
    page: u64,
) -> Result<Page<ModerationGameSummary>, AppError> {
    let db = db::get().await?;
    list_games_with_conn(db, search, page).await
}

/// Variante explicite de `list_games` sur une connexion fournie.
pub(crate) async fn list_games_with_conn(
    conn: &impl ConnectionTrait,
    search: String,
    page: u64,
) -> Result<Page<ModerationGameSummary>, AppError> {
    let search = search.trim();
    validate_search_query(search)?;
    validate_page(page)?;
    let pattern = format!("%{}%", db::escape_like(search));
    let game_id_filter = Uuid::parse_str(search).ok();
    let offset = page.saturating_mul(MODERATION_GAME_PAGE_SIZE) as i64;

    let rows = GameListRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r#"
        SELECT
            g.id,
            g.won_score,
            g.lost_score,
            g.played_at,
            u.username AS recorded_by,
            COUNT(*) OVER () AS total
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
            (MODERATION_GAME_PAGE_SIZE as i64).into(),
            offset.into(),
        ],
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
            match total_row {
                Some(row) => row.try_get::<i64>("", "total").map_err(db::db_err)?.max(0) as u64,
                None => 0,
            }
        }
    };
    let items =
        assemble_game_summaries(conn, rows.into_iter().map(GameSummaryRow::from).collect()).await?;

    Ok(Page::new(items, page, total))
}

/// Récupère une partie avec ses participants pour l'éditeur.
pub async fn get_game(
    _actor: &user::Model,
    game_id: String,
) -> Result<ModerationGameSummary, AppError> {
    let game_id = Uuid::parse_str(&game_id).map_err(|_| invalid_game_id())?;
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
pub async fn update_game(actor: &user::Model, input: GameEditInput) -> Result<(), AppError> {
    let db = db::get().await?;
    update_game_with_db(db, actor, input).await
}

/// Variante explicite de `update_game` sur une connexion fournie.
pub(crate) async fn update_game_with_db(
    db: &DatabaseConnection,
    actor: &user::Model,
    input: GameEditInput,
) -> Result<(), AppError> {
    let Ok(game_id) = Uuid::parse_str(&input.game_id) else {
        return Err(invalid_game_id());
    };

    let sent_game = GameSendItem {
        left_score: input.won_score,
        right_score: input.lost_score,
        left_team: input.winning_team.clone(),
        right_team: input.losing_team.clone(),
    };
    validate_edited_game(&sent_game)?;

    let transaction = db.begin().await.map_err(db::db_err)?;
    let outcome = update_game_in_tx(&transaction, actor, game_id, input).await;
    finish_transaction("moderation::update_game", transaction, outcome).await
}

async fn update_game_in_tx(
    transaction: &DatabaseTransaction,
    actor: &user::Model,
    game_id: Uuid,
    input: GameEditInput,
) -> Result<(), AppError> {
    let Some(old_game) = game::Entity::find_by_id(game_id)
        .lock_exclusive()
        .one(transaction)
        .await
        .map_err(db::db_err)?
    else {
        return Err(not_found("Partie introuvable"));
    };

    let old_players = game_player::Entity::find()
        .filter(game_player::Column::GameId.eq(game_id))
        .all(transaction)
        .await
        .map_err(db::db_err)?;

    let [initial_winning_users, initial_losing_users] = db::map_usernames_with_conn(
        transaction,
        input.winning_team.clone(),
        input.losing_team.clone(),
    )
    .await?;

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
        return Err(validation("La partie doit contenir au moins un joueur"));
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
        return Err(not_found(
            "Un ou plusieurs joueurs n'existent plus dans la base de données",
        ));
    }

    // Re-résout les pseudonymes sous verrou : un renommage concurrent entre la
    // première résolution et le verrouillage ne doit pas appliquer la partie au
    // mauvais utilisateur.
    let [winning_users, losing_users] = db::split_teams(
        input.winning_team.clone(),
        input.losing_team.clone(),
        locked_users,
    )?;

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
    let users_by_id: HashMap<Uuid, UserWithElo> = refreshed_users
        .into_iter()
        .map(|user| {
            (
                user.id,
                UserWithElo {
                    id: user.id,
                    elo: user.elo.max(0) as u64,
                    games_played: user.games_played.max(0) as u64,
                },
            )
        })
        .collect();

    let winning_with_elo: Vec<UserWithElo> = winning_users
        .iter()
        .filter_map(|user| users_by_id.get(&user.id).cloned())
        .collect();
    let losing_with_elo: Vec<UserWithElo> = losing_users
        .iter()
        .filter_map(|user| users_by_id.get(&user.id).cloned())
        .collect();

    if winning_with_elo.len() != winning_users.len() || losing_with_elo.len() != losing_users.len()
    {
        return Err(not_found(
            "Un ou plusieurs joueurs n'existent plus dans la base de données",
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

    Ok(())
}

/// Supprime une partie et annule ses effets sur l'Elo et les compteurs.
pub async fn delete_game(actor: &user::Model, game_id: String) -> Result<(), AppError> {
    let db = db::get().await?;
    delete_game_with_db(db, actor, game_id).await
}

/// Variante explicite de `delete_game` sur une connexion fournie.
pub(crate) async fn delete_game_with_db(
    db: &DatabaseConnection,
    actor: &user::Model,
    game_id: String,
) -> Result<(), AppError> {
    let Ok(game_id) = Uuid::parse_str(&game_id) else {
        return Err(invalid_game_id());
    };

    let transaction = db.begin().await.map_err(db::db_err)?;
    let outcome = delete_game_in_tx(&transaction, actor, game_id).await;
    finish_transaction("moderation::delete_game", transaction, outcome).await
}

async fn delete_game_in_tx(
    transaction: &DatabaseTransaction,
    actor: &user::Model,
    game_id: Uuid,
) -> Result<(), AppError> {
    let Some(game_record) = game::Entity::find_by_id(game_id)
        .lock_exclusive()
        .one(transaction)
        .await
        .map_err(db::db_err)?
    else {
        return Err(not_found("Partie introuvable"));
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
        return Err(not_found(
            "Un ou plusieurs joueurs n'existent plus dans la base de données",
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

    Ok(())
}

/// Annule les effets d'une participation : Elo, parties jouées et victoires.
///
/// `games_won` est borné par le nouveau `games_played` pour rester valide même
/// si un administrateur a édité les statistiques à la main entre-temps.
async fn reverse_game_effect(
    conn: &impl ConnectionTrait,
    user_id: Uuid,
    elo_change: i64,
    won: bool,
) -> Result<(), AppError> {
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
    conn: &impl ConnectionTrait,
    user_id: Uuid,
    elo_change: i64,
    won: bool,
) -> Result<(), AppError> {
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
pub(super) async fn games_for_user(
    conn: &impl ConnectionTrait,
    user_id: Uuid,
    limit: u64,
) -> Result<Vec<ModerationGameSummary>, AppError> {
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
) -> Result<Vec<ModerationGameSummary>, AppError> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let game_ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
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
        .map_err(db::db_err)?;

    let mut players_by_game: HashMap<Uuid, Vec<ModerationGamePlayer>> = HashMap::new();
    for (game_id, elo_change, won, user_id, username, elo) in participants {
        players_by_game
            .entry(game_id)
            .or_default()
            .push(ModerationGamePlayer {
                user_id: user_id.to_string(),
                username,
                elo,
                elo_change,
                won,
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
    total: i64,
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
