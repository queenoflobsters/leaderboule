use std::{collections::HashMap, fmt, time::Duration};

use dioxus::server::ServerFnError;
use sea_orm::{
    ColumnTrait, ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, DbErr,
    EntityTrait, FromQueryResult, JoinType, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect,
    RelationTrait, Set, Statement, TransactionTrait,
};
use tokio::sync::OnceCell;
use uuid::Uuid;

use crate::{
    api::db::{
        current_user::{GameSearchItem, UserProfile},
        global::{
            GameSendItem, LeaderboardSortMethod, LeaderboardUserCard, PlayerGameLog, UserSearchItem,
        },
    },
    server::{
        config, elo,
        entities::{game, game_player, user},
        utils,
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

/// Schéma PostgreSQL complet, embarqué dans le binaire.
const INIT_SQL: &str = include_str!("../init.sql");

/// Référence à la base de données.
pub static DB: OnceCell<DatabaseConnection> = OnceCell::const_new();

const USER_PAGE_SIZE: u64 = 8;
const GAME_PAGE_SIZE: u64 = 5;
const GAME_REGISTRY_COOLDOWN: u64 = 15 * 60;
const MAX_SEARCH_QUERY_CHARS: usize = 100;
const MAX_PAGE: u64 = 10_000;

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

/// Initialise la connexion PostgreSQL, crée le schéma s'il n'existe pas et
/// remplit la connexion globale. Appelée une fois au démarrage avant de servir.
pub async fn init() -> Result<(), InitError> {
    if DB.get().is_some() {
        return Ok(());
    }

    let database_url = config::database_url().map_err(|error| InitError::new(error.to_string()))?;

    let mut options = ConnectOptions::new(database_url);
    options
        .max_connections(10)
        .min_connections(1)
        .connect_timeout(Duration::from_secs(10))
        .sqlx_logging(false);

    // Ne pas inclure l'erreur brute de connexion : elle peut contenir l'URL
    // complète, donc le mot de passe.
    let db = Database::connect(options).await.map_err(|_| {
        InitError::new(
            "Impossible de se connecter à PostgreSQL ; vérifiez DATABASE_URL et que le serveur est disponible",
        )
    })?;

    ensure_schema(&db).await?;

    // Les emails de `ADMIN_EMAILS` déjà présents en base doivent toujours
    // avoir le rôle admin, même après une rétrogradation manuelle.
    crate::server::access::sync_env_admins(&db)
        .await
        .map_err(|error| {
            let cause = match error {
                ServerFnError::ServerError { message, .. } => message,
                other => other.to_string(),
            };
            InitError::new(format!(
                "Impossible de synchroniser les administrateurs du .env : {cause}"
            ))
        })?;

    DB.set(db)
        .map_err(|_| InitError::new("La base de données est déjà initialisée"))?;

    Ok(())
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

/// Crée le schéma au premier démarrage.
///
/// Il n'y a pas encore de base existante à migrer : `init.sql` est le schéma
/// de référence et n'est exécuté que si la table `users` est absente. Un
/// redémarrage normal ne rejoue donc jamais le script, mais la colonne additive
/// `must_change_password` est ajoutée de manière idempotente à chaque démarrage
/// pour les bases existantes (en attendant le runner de migrations D1).
async fn ensure_schema(db: &DatabaseConnection) -> Result<(), InitError> {
    let statement = Statement::from_string(
        DbBackend::Postgres,
        "SELECT to_regclass('users') IS NOT NULL AS initialized",
    );

    let row = db.query_one_raw(statement).await.map_err(|error| {
        InitError::new(format!(
            "Impossible de vérifier le schéma PostgreSQL : {error}"
        ))
    })?;
    let already_initialized = match row {
        Some(row) => row.try_get::<bool>("", "initialized").map_err(|error| {
            InitError::new(format!(
                "Réponse inattendue lors de la vérification du schéma PostgreSQL : {error}"
            ))
        })?,
        None => false,
    };

    if !already_initialized {
        // Le DDL PostgreSQL est transactionnel : un échec ne laisse pas un schéma
        // à moitié créé derrière lui.
        let transaction = db.begin().await.map_err(|error| {
            InitError::new(format!(
                "Impossible de démarrer la création du schéma PostgreSQL : {error}"
            ))
        })?;
        transaction
            .execute_unprepared(INIT_SQL)
            .await
            .map_err(|error| {
                InitError::new(format!(
                    "Impossible de créer le schéma PostgreSQL : {error}"
                ))
            })?;
        transaction.commit().await.map_err(|error| {
            InitError::new(format!(
                "Impossible de valider la création du schéma PostgreSQL : {error}"
            ))
        })?;
    }

    ensure_user_cred_schema(db).await
}

/// Ajoute la colonne `must_change_password` aux bases déjà initialisées.
///
/// Le DDL est idempotent et exécuté à chaque démarrage, avant de servir les
/// requêtes. La migration versionnée D1 reprendra cette colonne dans sa base.
async fn ensure_user_cred_schema(conn: &impl ConnectionTrait) -> Result<(), InitError> {
    conn.execute_unprepared(
        "ALTER TABLE user_creds ADD COLUMN IF NOT EXISTS must_change_password BOOLEAN NOT NULL DEFAULT FALSE",
    )
    .await
    .map_err(|error| {
        InitError::new(format!(
            "Impossible de mettre à jour le schéma PostgreSQL : {error}"
        ))
    })?;

    Ok(())
}

/// Convertit une erreur SeaORM en erreur de server function.
pub fn db_err(error: DbErr) -> ServerFnError {
    ServerFnError::new(error.to_string())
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
    user::Entity::find()
        .filter(user::Column::Email.eq(email))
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
    if let Some(recent_game) = get_recent_game(user_id).await? {
        let remaining_secs = (recent_game.played_at as u64 + GAME_REGISTRY_COOLDOWN)
            .saturating_sub(utils::current_time_secs());
        return Ok(Err(format!(
            "Tu pourras entrer une nouvelle partie dans {:02}:{:02}",
            remaining_secs / 60,
            remaining_secs % 60
        )));
    }

    if let Err(e) = elo::verify_game(&sent_game) {
        return Ok(Err(e));
    }

    let [left_team_users, right_team_users] =
        match map_usernames(sent_game.left_team, sent_game.right_team).await? {
            Ok(teams) => teams,
            Err(e) => return Ok(Err(e)),
        };

    if !left_team_users.iter().any(|user| user.id == user_id)
        && !right_team_users.iter().any(|user| user.id == user_id)
    {
        return Ok(Err("L'utilisateur entrant la partie doit jouer".to_string()));
    }

    let updates = elo::compute_changes(
        sent_game.left_score,
        sent_game.right_score,
        left_team_users,
        right_team_users,
    );

    let game_id = Uuid::now_v7();
    let won_score = sent_game.left_score.max(sent_game.right_score);
    let lost_score = sent_game.left_score.min(sent_game.right_score);
    let played_at = utils::current_time_secs();
    let game = game::ActiveModel {
        id: Set(game_id),
        won_score: Set(won_score as i64),
        lost_score: Set(lost_score as i64),
        recorded_by: Set(user_id),
        played_at: Set(played_at as i64),
    };

    let db = get().await?;
    let transaction = db.begin().await.map_err(db_err)?;

    game::Entity::insert(game)
        .exec(&transaction)
        .await
        .map_err(db_err)?;

    game_player::Entity::insert_many(updates.iter().map(|update| game_player::ActiveModel {
        game_id: Set(game_id),
        user_id: Set(update.id),
        elo_change: Set(update.elo_change),
        won: Set(update.won),
    }))
    .exec(&transaction)
    .await
    .map_err(db_err)?;

    for update in &updates {
        // Les compteurs et l'elo sont mis à jour de façon atomique pour éviter
        // qu'une partie simultanée n'écrase les statistiques de l'autre.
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

    transaction.commit().await.map_err(db_err)?;

    Ok(Ok(()))
}

/// Vérifie si un utilisateur a rentré une partie récemment, pour éviter les spams.
async fn get_recent_game(user_id: Uuid) -> Result<Option<game::Model>, ServerFnError> {
    let cutoff_time = utils::current_time_secs().saturating_sub(GAME_REGISTRY_COOLDOWN) as i64;

    game::Entity::find()
        .join(JoinType::InnerJoin, game::Relation::GamePlayer.def())
        .filter(game_player::Column::UserId.eq(user_id))
        .filter(game::Column::PlayedAt.gte(cutoff_time))
        .order_by_desc(game::Column::PlayedAt)
        .one(get().await?)
        .await
        .map_err(db_err)
}

/// Associe à chaque nom d'utilisateur son `user_id` et son `elo`,
/// pour le calcul d'elo par la suite.
pub(crate) async fn map_usernames(
    left_team: Vec<String>,
    right_team: Vec<String>,
) -> Result<Result<[Vec<UserWithElo>; 2], String>, ServerFnError> {
    let usernames: Vec<String> = left_team.iter().chain(right_team.iter()).cloned().collect();

    let users = user::Entity::find()
        .filter(user::Column::Username.is_in(usernames))
        .all(get().await?)
        .await
        .map_err(db_err)?;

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
        return Ok(Err(
            "Un ou plusieurs joueurs n'existent pas dans la base de données".to_string(),
        ));
    };
    let Some(right_team_users) = take_team(right_team, &mut users_by_name) else {
        return Ok(Err(
            "Un ou plusieurs joueurs n'existent pas dans la base de données".to_string(),
        ));
    };

    Ok(Ok([left_team_users, right_team_users]))
}

/// Récupère l'historique des parties d'un utilisateur.
pub async fn get_game_history(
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
        ORDER BY g.played_at DESC
        LIMIT $2 OFFSET $3
        "#,
        [
            user_id.into(),
            (GAME_PAGE_SIZE as i64).into(),
            offset.into(),
        ],
    ))
    .all(get().await?)
    .await
    .map_err(db_err)?;

    if games.is_empty() {
        return Ok(Vec::new());
    }

    let game_ids: Vec<Uuid> = games.iter().map(|game| game.id).collect();
    let participants = game_player::Entity::find()
        .find_also_related(user::Entity)
        .filter(game_player::Column::GameId.is_in(game_ids))
        .all(get().await?)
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
    use sea_orm::{ConnectionTrait, DbBackend, Statement};
    use uuid::Uuid;

    use super::{ensure_schema, escape_like, validate_page, validate_search_query};
    use crate::server::test_support::TestDatabase;

    #[tokio::test]
    async fn legacy_user_creds_schema_gains_must_change_password_idempotently() {
        let Some(database) = TestDatabase::create().await else {
            return;
        };

        database
            .connection
            .execute_unprepared(
                r#"
                CREATE TABLE users (
                    id UUID PRIMARY KEY
                );
                CREATE TABLE user_creds (
                    id UUID PRIMARY KEY,
                    user_id UUID NOT NULL UNIQUE REFERENCES users (id) ON DELETE CASCADE,
                    password_hash TEXT NOT NULL
                );
                "#,
            )
            .await
            .expect("création de l'ancien schéma impossible");

        let cred_id = Uuid::now_v7();
        let user_id = Uuid::now_v7();
        database
            .connection
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "INSERT INTO users (id) VALUES ($1)",
                [user_id.into()],
            ))
            .await
            .expect("insertion de l'ancien utilisateur impossible");
        database
            .connection
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "INSERT INTO user_creds (id, user_id, password_hash) VALUES ($1, $2, $3)",
                [cred_id.into(), user_id.into(), "$argon2id$legacy".into()],
            ))
            .await
            .expect("insertion de l'ancienne ligne impossible");

        ensure_schema(&database.connection)
            .await
            .expect("migration additive impossible");
        ensure_schema(&database.connection)
            .await
            .expect("migration additive non idempotente");

        let row = database
            .connection
            .query_one_raw(Statement::from_string(
                DbBackend::Postgres,
                "SELECT column_name, is_nullable, column_default FROM information_schema.columns \
                 WHERE table_schema = current_schema() AND table_name = 'user_creds' \
                 AND column_name = 'must_change_password'",
            ))
            .await
            .expect("lecture de la colonne impossible")
            .expect("colonne must_change_password absente");
        let is_nullable: String = row.try_get("", "is_nullable").expect("is_nullable attendu");
        assert_eq!(is_nullable, "NO");
        let column_default: Option<String> = row
            .try_get("", "column_default")
            .expect("column_default attendu");
        assert_eq!(column_default.as_deref(), Some("false"));

        let existing = database
            .connection
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT must_change_password FROM user_creds WHERE id = $1",
                [cred_id.into()],
            ))
            .await
            .expect("lecture de la ligne existante impossible")
            .expect("ligne existante introuvable");
        let must_change: bool = existing
            .try_get("", "must_change_password")
            .expect("booléen must_change_password attendu");
        assert!(!must_change);

        database.cleanup().await;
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
}
