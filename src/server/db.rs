use std::{collections::HashMap, fmt, ops::Deref, time::Duration};

use dioxus::{logger::tracing::warn, server::ServerFnError};
use sea_orm::{
    sea_query::LockType, ColumnTrait, ConnectOptions, ConnectionTrait, Database,
    DatabaseConnection, DatabaseTransaction, DbBackend, DbErr, EntityTrait, FromQueryResult,
    JoinType, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, RelationTrait, RuntimeErr, Set,
    SqlErr, Statement, TransactionTrait,
};
use tokio::sync::OnceCell;
use uuid::Uuid;

use crate::{
    api::{
        db::{
            current_user::{GameSearchItem, UserProfile},
            global::{
                GameSendItem, LeaderboardSortMethod, LeaderboardUserCard, PlayerGameLog,
                UserSearchItem,
            },
        },
        validation::normalize_email,
    },
    server::{
        config, elo,
        entities::{game, game_player, user},
        migrations, utils,
    },
};

/// Erreur d'initialisation de la base de données, sûre à journaliser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitError(String);

impl InitError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for InitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InitError {}

/// Référence à la base de données.
pub static DB: OnceCell<DatabaseConnection> = OnceCell::const_new();

const USER_PAGE_SIZE: u64 = 8;
const GAME_PAGE_SIZE: u64 = 5;
const GAME_REGISTRY_COOLDOWN: u64 = 15 * 60;
const MAX_SEARCH_QUERY_CHARS: usize = 100;
const MAX_PAGE: u64 = 10_000;
/// Intervalle fixe entre deux purges des sessions expirées.
const SESSION_CLEANUP_INTERVAL: Duration = Duration::from_secs(60 * 60);

fn invalid_input(message: &str) -> ServerFnError {
    ServerFnError::ServerError {
        message: message.to_string(),
        code: 400,
        details: None,
    }
}

/// Refuse une recherche trop longue pour éviter les requêtes démesurées.
pub(crate) fn validate_search_query(search_query: &str) -> Result<(), ServerFnError> {
    if search_query.chars().count() > MAX_SEARCH_QUERY_CHARS {
        return Err(invalid_input(&format!(
            "Recherche trop longue ({MAX_SEARCH_QUERY_CHARS} caractères maximum)"
        )));
    }
    Ok(())
}

/// Borne le numéro de page pour éviter les offsets négatifs ou démesurés.
pub(crate) fn validate_page(page: u64) -> Result<(), ServerFnError> {
    if page > MAX_PAGE {
        return Err(invalid_input("Page invalide"));
    }
    Ok(())
}

/// Petite structure pour le calcul d'elo.
#[derive(Clone)]
pub struct UserWithElo {
    pub id: Uuid,
    pub elo: u64,
    /// Nombre de parties jouées avant la partie en cours de calcul.
    pub games_played: u64,
}

/// Options du pool applicatif PostgreSQL construites depuis la configuration validée.
pub(crate) fn pool_connect_options(
    database_url: &str,
    pool_config: &config::PoolConfig,
) -> ConnectOptions {
    // SeaORM mappe `connect_timeout` sur l'acquire_timeout sqlx puis l'écrase
    // avec `acquire_timeout` : les deux variables partagent donc un seul délai
    // effectif (le plus contraignant) pour que DB_CONNECT_TIMEOUT_SECS ne soit
    // jamais ignoré.
    let effective_timeout = pool_config.connect_timeout.min(pool_config.acquire_timeout);
    let mut options = ConnectOptions::new(database_url.to_string());
    options
        .max_connections(pool_config.max_connections)
        .min_connections(pool_config.min_connections)
        .connect_timeout(effective_timeout)
        .acquire_timeout(effective_timeout)
        .idle_timeout(pool_config.idle_timeout)
        .max_lifetime(pool_config.max_lifetime)
        .statement_timeout(pool_config.statement_timeout)
        .sqlx_logging(false);
    options
}

/// Initialise la connexion PostgreSQL, applique les migrations D1 puis remplit
/// la connexion globale. Appelée une fois au démarrage avant de servir (D1, D2).
pub async fn init() -> Result<(), InitError> {
    if DB.get().is_some() {
        return Ok(());
    }

    let database_url = config::database_url().map_err(|error| InitError::new(error.to_string()))?;
    let pool_config = config::pool_config()
        .ok_or_else(|| InitError::new("configuration du pool PostgreSQL non initialisée"))?;

    // Ne pas inclure l'erreur brute de connexion : elle peut contenir l'URL
    // complète, donc le mot de passe. Le résumé passe par la rédaction existante
    // (SQLSTATE/type d'erreur, jamais l'URL ni de PII).
    let db = Database::connect(pool_connect_options(database_url, pool_config))
        .await
        .map_err(|error| {
            let cause = migrations::describe_db_failure(&error);
            InitError::new(format!(
                "Impossible de se connecter à PostgreSQL ({cause}) ; vérifiez DATABASE_URL et que le serveur est disponible"
            ))
        })?;

    if let Err(error) = migrations::run(database_url, pool_config, None).await {
        let _ = db.close_by_ref().await;
        return Err(InitError::new(format!(
            "Échec des migrations PostgreSQL : {error}"
        )));
    }

    DB.set(db)
        .map_err(|_| InitError::new("La base de données est déjà initialisée"))?;

    spawn_session_cleanup();
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum SessionCleanupOutcome {
    Deleted(u64),
    Failed,
    Unavailable,
}

/// Exécute un tick de nettoyage des sessions expirées avec la connexion
/// fournie (ou son absence), sans jamais paniquer.
async fn run_session_cleanup_tick(
    connection: Result<&DatabaseConnection, ServerFnError>,
) -> SessionCleanupOutcome {
    match connection {
        Ok(db) => match crate::server::auth::session::delete_expired_with_conn(db).await {
            Ok(deleted) => SessionCleanupOutcome::Deleted(deleted),
            Err(error) => {
                warn!(
                    operation = "session_cleanup",
                    cause = %crate::server::error::describe_db_error(&error),
                    "Nettoyage périodique des sessions expirées impossible"
                );
                SessionCleanupOutcome::Failed
            }
        },
        Err(error) => {
            warn!(
                operation = "session_cleanup",
                cause = %error,
                "Base indisponible pour le nettoyage des sessions expirées"
            );
            SessionCleanupOutcome::Unavailable
        }
    }
}

/// Lance la tâche périodique de suppression des sessions expirées.
///
/// Le premier tick est immédiat (nettoyage opportuniste au démarrage), puis
/// la purge se répète toutes les `SESSION_CLEANUP_INTERVAL`. Une base
/// momentanément indisponible est signalée sans jamais paniquer la tâche.
fn spawn_session_cleanup() {
    tokio::spawn(async {
        let mut ticker = tokio::time::interval(SESSION_CLEANUP_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            let connection = get().await;
            let _ = run_session_cleanup_tick(connection).await;
        }
    });
}

/// Retourne la connexion globale, déjà initialisée au démarrage.
///
/// Ne déclenche jamais d'initialisation paresseuse.
pub async fn get() -> Result<&'static DatabaseConnection, ServerFnError> {
    DB.get().ok_or_else(|| ServerFnError::ServerError {
        message: "Base de données non initialisée".to_string(),
        code: 500,
        details: None,
    })
}

/// Convertit une erreur SeaORM en erreur de server function.
pub fn db_err(error: DbErr) -> ServerFnError {
    ServerFnError::new(error.to_string())
}

/// Détecte une violation d'unicité PostgreSQL typée sur la contrainte nommée,
/// sans inspecter le texte de l'erreur.
pub(crate) fn is_unique_constraint_violation(error: &DbErr, constraint: &str) -> bool {
    if !matches!(error.sql_err(), Some(SqlErr::UniqueConstraintViolation(_))) {
        return false;
    }

    if let DbErr::Query(RuntimeErr::SqlxError(sqlx_error))
    | DbErr::Exec(RuntimeErr::SqlxError(sqlx_error)) = error
    {
        if let sea_orm::sqlx::Error::Database(database_error) = sqlx_error.deref() {
            return database_error.constraint() == Some(constraint);
        }
    }

    false
}

/// Récupère un utilisateur par son identifiant.
pub async fn get_user(user_id: Uuid) -> Result<Option<user::Model>, ServerFnError> {
    user::Entity::find_by_id(user_id)
        .one(get().await?)
        .await
        .map_err(db_err)
}

/// Récupère un utilisateur par son adresse e-mail.
///
/// Façade historique conservée ; les appelants avec connexion explicite
/// utilisent `get_user_by_email_with_conn`.
#[allow(dead_code)]
pub async fn get_user_by_email(email: &str) -> Result<Option<user::Model>, ServerFnError> {
    get_user_by_email_with_conn(get().await?, email).await
}

/// Variante explicite de `get_user_by_email` pour les connexions/transactions.
pub(crate) async fn get_user_by_email_with_conn(
    conn: &impl ConnectionTrait,
    email: &str,
) -> Result<Option<user::Model>, ServerFnError> {
    let email = normalize_email(email);
    user::Entity::find()
        .filter(user::Column::Email.eq(email.as_str()))
        .one(conn)
        .await
        .map_err(db_err)
}

/// Récupère le nom d'utilisateur d'un utilisateur.
pub async fn get_username(user_id: Uuid) -> Result<Option<String>, ServerFnError> {
    user::Entity::find_by_id(user_id)
        .select_only()
        .column(user::Column::Username)
        .into_tuple::<String>()
        .one(get().await?)
        .await
        .map_err(db_err)
}

/// Récupère le profil complet d'un utilisateur pour la page Mon Compte.
pub async fn get_profile(user_id: Uuid) -> Result<UserProfile, ServerFnError> {
    let user = get_user(user_id)
        .await?
        .ok_or_else(|| ServerFnError::new("Utilisateur introuvable"))?;

    let games_lost = user.games_lost();
    let win_ratio = user.win_ratio();
    let rank = get_elo_rank(user.elo as u64).await?;

    Ok(UserProfile {
        email: user.email,
        username: user.username,
        member_since: user.member_since as u64,
        elo: user.elo as u64,
        best_elo: user.best_elo as u64,
        games_played: user.games_played as u64,
        games_won: user.games_won as u64,
        games_lost,
        win_ratio,
        rank: Some(rank),
    })
}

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

/// Enregistre une partie dans la base de données.
pub async fn register_game(
    user_id: Uuid,
    sent_game: GameSendItem,
) -> Result<Result<(), String>, ServerFnError> {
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
) -> Result<Result<(), String>, ServerFnError> {
    if let Err(e) = elo::verify_game(&sent_game) {
        return Ok(Err(e));
    }

    let transaction = db.begin().await.map_err(db_err)?;
    let outcome = register_game_in_tx(&transaction, user_id, sent_game).await;

    match outcome {
        Ok(Ok(())) => {
            transaction.commit().await.map_err(db_err)?;
            Ok(Ok(()))
        }
        Ok(Err(message)) => {
            transaction.rollback().await.map_err(db_err)?;
            Ok(Err(message))
        }
        Err(error) => {
            if transaction.rollback().await.is_err() {
                warn!("Partie : échec du rollback de l'enregistrement");
            }
            Err(error)
        }
    }
}

async fn register_game_in_tx(
    transaction: &DatabaseTransaction,
    user_id: Uuid,
    sent_game: GameSendItem,
) -> Result<Result<(), String>, ServerFnError> {
    if let Some(recent_game) = get_recent_game_with_conn(transaction, user_id).await? {
        return Ok(Err(cooldown_message(&recent_game)));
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
        return Ok(Err("L'utilisateur entrant la partie doit jouer".to_string()));
    }

    let left_score = sent_game.left_score;
    let right_score = sent_game.right_score;
    let [left_team_users, right_team_users] =
        match map_usernames_locked(transaction, sent_game.left_team, sent_game.right_team).await? {
            Ok(teams) => teams,
            Err(e) => return Ok(Err(e)),
        };

    // Re-contrôle après verrouillage des participants : une partie concurrente
    // du même utilisateur a pu être validée pendant l'attente du verrou.
    if let Some(recent_game) = get_recent_game_with_conn(transaction, user_id).await? {
        return Ok(Err(cooldown_message(&recent_game)));
    }

    if !left_team_users.iter().any(|user| user.id == user_id)
        && !right_team_users.iter().any(|user| user.id == user_id)
    {
        return Ok(Err("L'utilisateur entrant la partie doit jouer".to_string()));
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

    Ok(Ok(()))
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
) -> Result<Option<game::Model>, ServerFnError> {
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

/// Associe à chaque nom d'utilisateur son `user_id` et son `elo`,
/// pour le calcul d'elo par la suite.
#[allow(dead_code)]
pub(crate) async fn map_usernames(
    left_team: Vec<String>,
    right_team: Vec<String>,
) -> Result<Result<[Vec<UserWithElo>; 2], String>, ServerFnError> {
    let db = get().await?;
    map_usernames_with_conn(db, left_team, right_team).await
}

/// Variante explicite de `map_usernames` sur une connexion fournie.
pub(crate) async fn map_usernames_with_conn(
    conn: &impl ConnectionTrait,
    left_team: Vec<String>,
    right_team: Vec<String>,
) -> Result<Result<[Vec<UserWithElo>; 2], String>, ServerFnError> {
    let usernames: Vec<String> = left_team.iter().chain(right_team.iter()).cloned().collect();

    let users = user::Entity::find()
        .filter(user::Column::Username.is_in(usernames))
        .all(conn)
        .await
        .map_err(db_err)?;

    Ok(split_teams(left_team, right_team, users))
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
) -> Result<Result<[Vec<UserWithElo>; 2], String>, ServerFnError> {
    let usernames: Vec<String> = left_team.iter().chain(right_team.iter()).cloned().collect();

    let users = user::Entity::find()
        .filter(user::Column::Username.is_in(usernames))
        .order_by_asc(user::Column::Id)
        .lock(LockType::NoKeyUpdate)
        .all(transaction)
        .await
        .map_err(db_err)?;

    Ok(split_teams(left_team, right_team, users))
}

pub(crate) fn split_teams(
    left_team: Vec<String>,
    right_team: Vec<String>,
    users: Vec<user::Model>,
) -> Result<[Vec<UserWithElo>; 2], String> {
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
        return Err("Un ou plusieurs joueurs n'existent pas dans la base de données".to_string());
    };
    let Some(right_team_users) = take_team(right_team, &mut users_by_name) else {
        return Err("Un ou plusieurs joueurs n'existent pas dans la base de données".to_string());
    };

    Ok([left_team_users, right_team_users])
}

/// Récupère l'historique des parties d'un utilisateur.
pub async fn get_game_history(
    user_id: Uuid,
    current_page: u64,
) -> Result<Vec<GameSearchItem>, ServerFnError> {
    let db = get().await?;
    get_game_history_with_conn(db, user_id, current_page).await
}

/// Variante explicite de `get_game_history` sur une connexion fournie.
pub(crate) async fn get_game_history_with_conn(
    conn: &impl ConnectionTrait,
    user_id: Uuid,
    current_page: u64,
) -> Result<Vec<GameSearchItem>, ServerFnError> {
    validate_page(current_page)?;
    let offset = current_page.saturating_mul(GAME_PAGE_SIZE) as i64;

    let games = GameHistoryRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r#"
        SELECT g.id, gp.elo_change, g.won_score, g.lost_score, g.played_at
        FROM games g
        JOIN game_players gp ON gp.game_id = g.id
        WHERE gp.user_id = $1
        ORDER BY g.played_at DESC, g.id DESC
        LIMIT $2 OFFSET $3
        "#,
        [
            user_id.into(),
            (GAME_PAGE_SIZE as i64).into(),
            offset.into(),
        ],
    ))
    .all(conn)
    .await
    .map_err(db_err)?;

    if games.is_empty() {
        return Ok(Vec::new());
    }

    let game_ids: Vec<Uuid> = games.iter().map(|game| game.id).collect();
    let participants = game_player::Entity::find()
        .find_also_related(user::Entity)
        .filter(game_player::Column::GameId.is_in(game_ids))
        .all(conn)
        .await
        .map_err(db_err)?;

    let mut players_by_game: HashMap<Uuid, (Vec<PlayerGameLog>, Vec<PlayerGameLog>)> =
        HashMap::new();

    for (participation, user) in participants {
        let Some(user) = user else {
            continue;
        };
        let player = PlayerGameLog {
            username: user.username,
            elo_change: participation.elo_change,
        };
        let entry = players_by_game.entry(participation.game_id).or_default();
        if participation.won {
            entry.0.push(player);
        } else {
            entry.1.push(player);
        }
    }

    Ok(games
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
        .collect())
}

#[derive(FromQueryResult)]
struct GameHistoryRow {
    id: Uuid,
    elo_change: i64,
    won_score: i64,
    lost_score: i64,
    played_at: i64,
}

/// Échappe les caractères spéciaux d'un motif `LIKE`/`ILIKE`.
pub(crate) fn escape_like(input: &str) -> String {
    input
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, time::Duration};

    use sea_orm::{
        ActiveModelTrait, EntityTrait, PaginatorTrait, QuerySelect, Set, TransactionTrait,
    };
    use uuid::Uuid;

    use crate::{
        api::{
            db::global::GameSendItem,
            types::{UserRole, UserStatus},
        },
        server::{
            elo,
            entities::{game, game_player, session as session_entity, user},
            test_support::TestDatabase,
        },
    };

    use super::{
        config::PoolConfig, escape_like, pool_connect_options, validate_page, validate_search_query,
    };

    async fn seed_user(database: &TestDatabase, username: &str, elo: i64) -> Uuid {
        let user_id = Uuid::now_v7();
        user::ActiveModel {
            id: Set(user_id),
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
        user_id
    }

    fn game_request(
        left_score: u64,
        right_score: u64,
        left_team: &[&str],
        right_team: &[&str],
    ) -> GameSendItem {
        GameSendItem {
            left_score,
            right_score,
            left_team: left_team.iter().map(|name| name.to_string()).collect(),
            right_team: right_team.iter().map(|name| name.to_string()).collect(),
        }
    }

    fn simulate_register_order(
        initial: &[(Uuid, i64)],
        games: &[(u64, u64, Vec<Uuid>, Vec<Uuid>)],
    ) -> HashMap<Uuid, (i64, i64)> {
        let mut state: HashMap<Uuid, (i64, i64)> =
            initial.iter().map(|(id, elo)| (*id, (*elo, 0))).collect();
        for (left_score, right_score, winners, losers) in games {
            let to_players = |ids: &[Uuid], state: &HashMap<Uuid, (i64, i64)>| {
                ids.iter()
                    .map(|id| {
                        let (elo, games_played) = state[id];
                        super::UserWithElo {
                            id: *id,
                            elo: elo.max(0) as u64,
                            games_played: games_played.max(0) as u64,
                        }
                    })
                    .collect::<Vec<_>>()
            };
            let left = to_players(winners, &state);
            let right = to_players(losers, &state);
            for update in elo::compute_changes(*left_score, *right_score, left, right) {
                let entry = state.get_mut(&update.id).expect("joueur simulé présent");
                entry.0 = (entry.0 + update.elo_change).max(0);
                entry.1 += 1;
            }
        }
        state
    }

    #[test]
    fn pool_connect_options_maps_all_pool_config_fields() {
        let pool_config = PoolConfig {
            max_connections: 25,
            min_connections: 3,
            connect_timeout: Duration::from_secs(3),
            acquire_timeout: Duration::from_secs(7),
            idle_timeout: Duration::from_secs(120),
            max_lifetime: Duration::from_secs(900),
            statement_timeout: Duration::from_secs(45),
        };
        let options = pool_connect_options("postgres://user:pass@127.0.0.1/db", &pool_config);

        assert_eq!(options.get_max_connections(), Some(25));
        assert_eq!(options.get_min_connections(), Some(3));
        // Un seul délai effectif (minimum des deux) car sqlx n'a qu'un acquire_timeout.
        assert_eq!(options.get_connect_timeout(), Some(Duration::from_secs(3)));
        assert_eq!(options.get_acquire_timeout(), Some(Duration::from_secs(3)));
        assert_eq!(
            options.get_idle_timeout(),
            Some(Some(Duration::from_secs(120)))
        );
        assert_eq!(
            options.get_max_lifetime(),
            Some(Some(Duration::from_secs(900)))
        );
        assert_eq!(
            options.get_statement_timeout(),
            Some(Duration::from_secs(45))
        );
        assert!(!options.get_sqlx_logging());

        let acquire_smaller = PoolConfig {
            connect_timeout: Duration::from_secs(10),
            acquire_timeout: Duration::from_secs(5),
            ..pool_config
        };
        let options = pool_connect_options("postgres://user:pass@127.0.0.1/db", &acquire_smaller);
        assert_eq!(options.get_connect_timeout(), Some(Duration::from_secs(5)));
        assert_eq!(options.get_acquire_timeout(), Some(Duration::from_secs(5)));
    }

    #[test]
    fn escape_like_leaves_regular_text_unchanged() {
        assert_eq!(escape_like("Marie-Claire 2"), "Marie-Claire 2");
    }

    #[test]
    fn escape_like_escapes_wildcards_and_backslash() {
        assert_eq!(escape_like("%"), "\\%");
        assert_eq!(escape_like("_"), "\\_");
        assert_eq!(escape_like("\\"), "\\\\");
        assert_eq!(escape_like("a%b_c\\d"), "a\\%b\\_c\\\\d");
        assert_eq!(escape_like("\\%_"), "\\\\\\%\\_");
    }

    #[test]
    fn search_query_length_is_bounded() {
        assert!(validate_search_query("").is_ok());
        assert!(validate_search_query(&"a".repeat(100)).is_ok());
        assert!(validate_search_query(&"é".repeat(100)).is_ok());
        assert!(validate_search_query(&"a".repeat(101)).is_err());
        assert!(validate_search_query(&"é".repeat(101)).is_err());
    }

    #[test]
    fn page_number_is_bounded() {
        assert!(validate_page(0).is_ok());
        assert!(validate_page(10_000).is_ok());
        assert!(validate_page(10_001).is_err());
        assert!(validate_page(u64::MAX).is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn register_game_enforces_cooldown_under_concurrency() {
        let Some(database) = TestDatabase::create_migrated().await else {
            return;
        };
        let recorder = seed_user(&database, "cooldown-recorder", 400).await;
        let opponent = seed_user(&database, "cooldown-opponent", 400).await;

        // Verrou témoin : les deux appels passent le premier contrôle de
        // cooldown puis attendent le verrou avant de poursuivre.
        let monitor = database
            .connection
            .begin()
            .await
            .expect("transaction témoin");
        user::Entity::find_by_id(recorder)
            .lock_exclusive()
            .one(&monitor)
            .await
            .expect("verrouillage témoin impossible")
            .expect("utilisateur témoin présent");
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(3));

        let first_db = database.connection.clone();
        let first_barrier = barrier.clone();
        let first = tokio::spawn(async move {
            first_barrier.wait().await;
            super::register_game_with_db(
                &first_db,
                recorder,
                game_request(13, 8, &["cooldown-recorder"], &["cooldown-opponent"]),
            )
            .await
        });
        let second_db = database.connection.clone();
        let second_barrier = barrier.clone();
        let second = tokio::spawn(async move {
            second_barrier.wait().await;
            super::register_game_with_db(
                &second_db,
                recorder,
                game_request(13, 8, &["cooldown-recorder"], &["cooldown-opponent"]),
            )
            .await
        });
        barrier.wait().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        monitor
            .rollback()
            .await
            .expect("libération du verrou témoin");
        let first = first.await.expect("tâche 1").expect("appel 1");
        let second = second.await.expect("tâche 2").expect("appel 2");
        let outcomes = [first, second];
        assert_eq!(outcomes.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(
            outcomes
                .iter()
                .filter(|result| matches!(result, Err(message) if message.contains("Tu pourras entrer une nouvelle partie")))
                .count(),
            1
        );

        assert_eq!(
            game::Entity::find()
                .count(&database.connection)
                .await
                .expect("comptage parties"),
            1
        );
        assert_eq!(
            game_player::Entity::find()
                .count(&database.connection)
                .await
                .expect("comptage participations"),
            2
        );

        let expected = elo::compute_changes(
            13,
            8,
            vec![super::UserWithElo {
                id: recorder,
                elo: 400,
                games_played: 0,
            }],
            vec![super::UserWithElo {
                id: opponent,
                elo: 400,
                games_played: 0,
            }],
        );
        for update in expected {
            let stored = user::Entity::find_by_id(update.id)
                .one(&database.connection)
                .await
                .expect("lecture utilisateur impossible")
                .expect("utilisateur présent");
            assert_eq!(stored.elo, (400 + update.elo_change).max(0));
            assert_eq!(stored.games_played, 1);
            assert_eq!(stored.games_won, i64::from(update.won));
        }

        database.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn register_game_rejects_non_participant_before_locking_users() {
        let Some(database) = TestDatabase::create_migrated().await else {
            return;
        };
        let caller = seed_user(&database, "non-player-caller", 400).await;
        let _victim = seed_user(&database, "locked-victim", 400).await;
        let _other = seed_user(&database, "locked-other", 400).await;

        // Un verrou témoin sur un joueur citer ne doit pas bloquer le refus
        // d'un appelant qui ne figure dans aucune équipe.
        let monitor = database
            .connection
            .begin()
            .await
            .expect("transaction témoin");
        user::Entity::find_by_id(_victim)
            .lock_exclusive()
            .one(&monitor)
            .await
            .expect("verrouillage témoin impossible")
            .expect("utilisateur témoin présent");

        let result = tokio::time::timeout(
            Duration::from_secs(2),
            super::register_game_with_db(
                &database.connection,
                caller,
                game_request(13, 8, &["locked-victim"], &["locked-other"]),
            ),
        )
        .await;
        monitor
            .rollback()
            .await
            .expect("libération du verrou témoin");
        let result = result
            .expect("le refus doit précéder le verrouillage des joueurs")
            .expect("appel register_game impossible");
        assert_eq!(
            result,
            Err("L'utilisateur entrant la partie doit jouer".to_string())
        );

        assert_eq!(
            game::Entity::find()
                .count(&database.connection)
                .await
                .expect("comptage parties"),
            0
        );

        database.cleanup().await;
    }

    #[tokio::test]
    async fn session_cleanup_tick_reports_deleted_and_unavailable() {
        let Some(database) = TestDatabase::create_migrated().await else {
            return;
        };
        let user_id = seed_user(&database, "cleanup-tick-user", 400).await;
        session_entity::ActiveModel {
            id: Set(Uuid::now_v7()),
            user_id: Set(user_id),
            expires_at: Set(1),
        }
        .insert(&database.connection)
        .await
        .expect("insertion session expirée impossible");

        let outcome = super::run_session_cleanup_tick(Ok(&database.connection)).await;
        assert_eq!(outcome, super::SessionCleanupOutcome::Deleted(1));

        let unavailable =
            super::run_session_cleanup_tick(Err(dioxus::server::ServerFnError::ServerError {
                message: "Base de données non initialisée".to_string(),
                code: 500,
                details: None,
            }))
            .await;
        assert_eq!(unavailable, super::SessionCleanupOutcome::Unavailable);

        database.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn register_game_computes_elo_from_locked_state_under_concurrency() {
        let Some(database) = TestDatabase::create_migrated().await else {
            return;
        };
        let u1 = seed_user(&database, "elo-u1", 400).await;
        let u2 = seed_user(&database, "elo-u2", 1200).await;
        let u3 = seed_user(&database, "elo-u3", 500).await;
        let u4 = seed_user(&database, "elo-u4", 400).await;

        // Verrou témoin sur un joueur commun : les deux parties concurrentes
        // doivent attendre ce verrou avant de lire l'état Elo verrouillé.
        let monitor = database
            .connection
            .begin()
            .await
            .expect("transaction témoin");
        user::Entity::find_by_id(u2)
            .lock_exclusive()
            .one(&monitor)
            .await
            .expect("verrouillage témoin impossible")
            .expect("utilisateur témoin présent");
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(3));

        let first_db = database.connection.clone();
        let first_barrier = barrier.clone();
        let first = tokio::spawn(async move {
            first_barrier.wait().await;
            super::register_game_with_db(
                &first_db,
                u1,
                game_request(13, 0, &["elo-u1", "elo-u2"], &["elo-u3"]),
            )
            .await
        });
        let second_db = database.connection.clone();
        let second_barrier = barrier.clone();
        let second = tokio::spawn(async move {
            second_barrier.wait().await;
            super::register_game_with_db(
                &second_db,
                u4,
                game_request(13, 8, &["elo-u4", "elo-u2"], &["elo-u3"]),
            )
            .await
        });
        barrier.wait().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        monitor
            .rollback()
            .await
            .expect("libération du verrou témoin");
        let first = first.await.expect("tâche 1").expect("appel 1");
        let second = second.await.expect("tâche 2").expect("appel 2");
        assert_eq!(first, Ok(()));
        assert_eq!(second, Ok(()));

        let initial = [(u1, 400), (u2, 1200), (u3, 500), (u4, 400)];
        let game1 = (13, 0, vec![u1, u2], vec![u3]);
        let game2 = (13, 8, vec![u4, u2], vec![u3]);
        let first_then_second = simulate_register_order(&initial, &[game1.clone(), game2.clone()]);
        let second_then_first = simulate_register_order(&initial, &[game2, game1]);
        assert_ne!(
            first_then_second, second_then_first,
            "le scénario doit dépendre de l'ordre de sérialisation"
        );

        let mut actual = HashMap::new();
        for id in [u1, u2, u3, u4] {
            let stored = user::Entity::find_by_id(id)
                .one(&database.connection)
                .await
                .expect("lecture utilisateur impossible")
                .expect("utilisateur présent");
            actual.insert(id, (stored.elo, stored.games_played));
        }
        assert!(
            actual == first_then_second || actual == second_then_first,
            "état Elo non sérialisé : {actual:?} ; attendu {first_then_second:?} ou {second_then_first:?}"
        );
        assert_eq!(
            game::Entity::find()
                .count(&database.connection)
                .await
                .expect("comptage parties"),
            2
        );
        assert_eq!(
            game_player::Entity::find()
                .count(&database.connection)
                .await
                .expect("comptage participations"),
            6
        );

        database.cleanup().await;
    }

    #[tokio::test]
    async fn game_history_orders_same_timestamp_by_id_desc() {
        let Some(database) = TestDatabase::create_migrated().await else {
            return;
        };
        let user_id = seed_user(&database, "history-tie", 400).await;
        let first_id = Uuid::from_u128(1);
        let second_id = Uuid::from_u128(2);
        for (game_id, won, lost) in [(first_id, 13, 8), (second_id, 13, 2)] {
            game::ActiveModel {
                id: Set(game_id),
                won_score: Set(won),
                lost_score: Set(lost),
                recorded_by: Set(user_id),
                played_at: Set(100),
            }
            .insert(&database.connection)
            .await
            .expect("insertion partie impossible");
            game_player::ActiveModel {
                game_id: Set(game_id),
                user_id: Set(user_id),
                elo_change: Set(10),
                won: Set(true),
            }
            .insert(&database.connection)
            .await
            .expect("insertion participation impossible");
        }

        let history = super::get_game_history_with_conn(&database.connection, user_id, 0)
            .await
            .expect("historique impossible");
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].lost_score, 2);
        assert_eq!(history[1].lost_score, 8);

        database.cleanup().await;
    }

    #[tokio::test]
    async fn unique_constraint_violation_is_detected_through_typed_db_error() {
        let Some(database) = TestDatabase::create_migrated().await else {
            return;
        };
        let _existing = seed_user(&database, "typed-unique", 400).await;
        let error = user::ActiveModel {
            id: Set(Uuid::now_v7()),
            email: Set("typed-unique-other@example.com".to_string()),
            username: Set("typed-unique".to_string()),
            member_since: Set(0),
            elo: Set(400),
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
        .expect_err("doublon de nom d'utilisateur attendu");
        assert!(super::is_unique_constraint_violation(
            &error,
            "users_username_unique"
        ));
        assert!(!super::is_unique_constraint_violation(
            &error,
            "users_email_unique"
        ));

        database.cleanup().await;
    }
}
