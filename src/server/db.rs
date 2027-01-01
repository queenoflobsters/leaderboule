use std::{fmt, ops::Deref, time::Duration};

use dioxus::{logger::tracing::warn, server::ServerFnError};
use sea_orm::{
    ColumnTrait, ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbErr, EntityTrait,
    QueryFilter, QuerySelect, RuntimeErr, SqlErr,
};
use tokio::sync::OnceCell;
use uuid::Uuid;

use crate::{
    api::{db::current_user::UserProfile, validation::normalize_email},
    server::{config, entities::user, migrations},
};

pub use crate::server::games::{get_game_history, register_game};
#[cfg(test)]
pub(crate) use crate::server::games::{get_game_history_with_conn, register_game_with_db};
pub(crate) use crate::server::games::{map_usernames_with_conn, split_teams};
pub use crate::server::leaderboard::{get_elo_rank, get_leaderboard_cards, search_user};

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
///
/// Journalise le contexte structuré (SQLSTATE/contrainte) sans SQL brut ni PII ;
/// le texte brut reste dans `ServerFnError` pour les appelants non migrés
/// jusqu'à la Phase 4.
pub fn db_err(error: DbErr) -> ServerFnError {
    crate::server::error::log_db_error("database", &error);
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
                        elo::UserWithElo {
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
            vec![elo::UserWithElo {
                id: recorder,
                elo: 400,
                games_played: 0,
            }],
            vec![elo::UserWithElo {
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
