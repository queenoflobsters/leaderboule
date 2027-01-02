use std::{fmt, ops::Deref, time::Duration};

use dioxus::logger::tracing::warn;
use sea_orm::{
    ColumnTrait, ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, DbErr,
    EntityTrait, QueryFilter, RuntimeErr, SqlErr, Statement,
};
use tokio::sync::OnceCell;
use uuid::Uuid;

use crate::{
    api::{db::current_user::UserProfile, error::AppError, validation::normalize_email},
    server::{audit, config, entities::user, migrations},
};

pub use crate::server::games::{get_game_history, get_public_game_history, register_game};
#[cfg(test)]
pub(crate) use crate::server::games::{get_game_history_with_conn, register_game_with_db};
pub(crate) use crate::server::games::{map_usernames_with_conn, split_teams};
pub use crate::server::leaderboard::{
    get_elo_rank, get_leaderboard_cards, get_public_profile, search_user,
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

/// Intervalle fixe entre deux purges des sessions expirées.
const SESSION_CLEANUP_INTERVAL: Duration = Duration::from_secs(60 * 60);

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
    connection: Result<&DatabaseConnection, AppError>,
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
                cause = %crate::server::error::describe_app_error(&error),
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
pub async fn get() -> Result<&'static DatabaseConnection, AppError> {
    DB.get().ok_or_else(|| {
        dioxus::logger::tracing::error!(
            operation = "db::get",
            cause = "base de données non initialisée",
            "Erreur PostgreSQL"
        );
        AppError::Internal
    })
}

/// Vérifie que la connexion globale répond encore (`/healthz`).
///
/// Ne déclenche jamais d'initialisation paresseuse et ne renvoie aucun détail
/// interne à l'appelant HTTP.
pub async fn ping() -> Result<(), AppError> {
    let db = get().await?;
    db.execute_raw(Statement::from_string(DbBackend::Postgres, "SELECT 1"))
        .await
        .map_err(db_err)?;
    Ok(())
}

/// Convertit une erreur SeaORM en `AppError::Internal` après journalisation
/// structurée (SQLSTATE/contrainte, sans SQL brut ni PII).
pub fn db_err(error: DbErr) -> AppError {
    crate::server::error::log_db_error("database", &error);
    AppError::Internal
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
pub async fn get_user(user_id: Uuid) -> Result<Option<user::Model>, AppError> {
    get_user_with_conn(get().await?, user_id).await
}

/// Variante explicite de `get_user` pour les connexions/transactions.
pub(crate) async fn get_user_with_conn(
    conn: &impl ConnectionTrait,
    user_id: Uuid,
) -> Result<Option<user::Model>, AppError> {
    user::Entity::find_by_id(user_id)
        .one(conn)
        .await
        .map_err(db_err)
}

/// Récupère un utilisateur par son adresse e-mail.
///
/// Façade historique conservée ; les appelants avec connexion explicite
/// utilisent `get_user_by_email_with_conn`.
#[allow(dead_code)]
pub async fn get_user_by_email(email: &str) -> Result<Option<user::Model>, AppError> {
    get_user_by_email_with_conn(get().await?, email).await
}

/// Variante explicite de `get_user_by_email` pour les connexions/transactions.
pub(crate) async fn get_user_by_email_with_conn(
    conn: &impl ConnectionTrait,
    email: &str,
) -> Result<Option<user::Model>, AppError> {
    let email = normalize_email(email);
    user::Entity::find()
        .filter(user::Column::Email.eq(email.as_str()))
        .one(conn)
        .await
        .map_err(db_err)
}

/// Construit le profil complet d'un utilisateur déjà chargé pour la page Mon Compte.
pub async fn profile_for_user(user: user::Model) -> Result<UserProfile, AppError> {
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
        show_game_history: user.show_game_history,
    })
}

/// Modifie la visibilité de l'historique des parties d'un utilisateur.
pub async fn set_game_history_visibility(user_id: Uuid, visible: bool) -> Result<(), AppError> {
    set_game_history_visibility_with_db(get().await?, user_id, visible).await
}

/// Variante explicite de `set_game_history_visibility` sur une connexion fournie.
pub(crate) async fn set_game_history_visibility_with_db(
    conn: &impl ConnectionTrait,
    user_id: Uuid,
    visible: bool,
) -> Result<(), AppError> {
    if set_game_history_visibility_with_conn(conn, user_id, visible).await? {
        audit::log_activity_best_effort_with_conn(
            conn,
            user_id,
            "game_history_visibility_changed",
            if visible {
                "Historique des parties rendu visible".to_string()
            } else {
                "Historique des parties masqué".to_string()
            },
        )
        .await;
    }
    Ok(())
}

/// Applique la visibilité et indique si la valeur a effectivement changé.
pub(crate) async fn set_game_history_visibility_with_conn(
    conn: &impl ConnectionTrait,
    user_id: Uuid,
    visible: bool,
) -> Result<bool, AppError> {
    let result = user::Entity::update_many()
        .set(user::ActiveModel {
            show_game_history: sea_orm::Set(visible),
            ..Default::default()
        })
        .filter(user::Column::Id.eq(user_id))
        .filter(user::Column::ShowGameHistory.ne(visible))
        .exec(conn)
        .await
        .map_err(db_err)?;

    if result.rows_affected > 0 {
        return Ok(true);
    }

    let exists = user::Entity::find_by_id(user_id)
        .one(conn)
        .await
        .map_err(db_err)?
        .is_some();
    if exists {
        Ok(false)
    } else {
        Err(AppError::NotFound {
            message: "Utilisateur introuvable".to_string(),
        })
    }
}

/// Récupère le profil complet d'un utilisateur pour la page Mon Compte.
#[allow(dead_code)]
pub async fn get_profile(user_id: Uuid) -> Result<UserProfile, AppError> {
    let user = get_user(user_id).await?.ok_or_else(|| AppError::NotFound {
        message: "Utilisateur introuvable".to_string(),
    })?;

    profile_for_user(user).await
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
        ActiveModelTrait, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QuerySelect, Set,
        TransactionTrait,
    };
    use uuid::Uuid;

    use crate::{
        api::{
            db::{current_user::GameHistorySortMethod, global::GameSendItem},
            error::AppError,
            types::{UserRole, UserStatus},
        },
        server::{
            elo,
            entities::{activity_log, game, game_player, session as session_entity, user},
            test_support::TestDatabase,
        },
    };

    use super::{config::PoolConfig, escape_like, pool_connect_options};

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

    #[tokio::test]
    async fn self_service_visibility_logs_activity_only_on_change() {
        let Some(database) = TestDatabase::create_migrated().await else {
            return;
        };
        let user_id = seed_user(&database, "visibility-self", 400).await;

        let count_visibility_logs = || async {
            activity_log::Entity::find()
                .filter(activity_log::Column::UserId.eq(user_id))
                .filter(activity_log::Column::Kind.eq("game_history_visibility_changed"))
                .count(&database.connection)
                .await
                .expect("comptage du journal d'activité impossible")
        };

        super::set_game_history_visibility_with_db(&database.connection, user_id, false)
            .await
            .expect("masquage impossible");
        assert_eq!(count_visibility_logs().await, 1);

        // Rejouer la même valeur ne journalise aucune activité supplémentaire.
        super::set_game_history_visibility_with_db(&database.connection, user_id, false)
            .await
            .expect("no-op de visibilité impossible");
        assert_eq!(count_visibility_logs().await, 1);

        super::set_game_history_visibility_with_db(&database.connection, user_id, true)
            .await
            .expect("réaffichage impossible");
        assert_eq!(count_visibility_logs().await, 2);

        let missing =
            super::set_game_history_visibility_with_db(&database.connection, Uuid::now_v7(), true)
                .await;
        assert!(matches!(missing, Err(AppError::NotFound { .. })));

        database.cleanup().await;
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
        let first = first.await.expect("tâche 1");
        let second = second.await.expect("tâche 2");
        let outcomes = [first, second];
        assert_eq!(outcomes.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(
            outcomes
                .iter()
                .filter(|result| matches!(result, Err(AppError::Conflict { message }) if message.contains("Tu pourras entrer une nouvelle partie")))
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
        let result = result.expect("le refus doit précéder le verrouillage des joueurs");
        assert!(matches!(
            result,
            Err(AppError::Validation { message, .. })
                if message == "L'utilisateur entrant la partie doit jouer"
        ));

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

        let unavailable = super::run_session_cleanup_tick(Err(AppError::Internal)).await;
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
        let first = first.await.expect("tâche 1");
        let second = second.await.expect("tâche 2");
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

        let history = super::get_game_history_with_conn(
            &database.connection,
            user_id,
            String::new(),
            GameHistorySortMethod::MostRecent,
            0,
        )
        .await
        .expect("historique impossible");
        assert_eq!(history.page, 0);
        assert_eq!(history.total, 2);
        assert_eq!(history.items.len(), 2);
        assert_eq!(history.items[0].lost_score, 2);
        assert_eq!(history.items[1].lost_score, 8);

        let out_of_range = super::get_game_history_with_conn(
            &database.connection,
            user_id,
            String::new(),
            GameHistorySortMethod::MostRecent,
            99,
        )
        .await
        .expect("historique hors bornes impossible");
        assert!(out_of_range.items.is_empty());
        assert_eq!(out_of_range.total, 2);
        assert_eq!(out_of_range.page, 99);

        let empty_user_id = seed_user(&database, "history-empty", 400).await;
        let empty_history = super::get_game_history_with_conn(
            &database.connection,
            empty_user_id,
            String::new(),
            GameHistorySortMethod::MostRecent,
            0,
        )
        .await
        .expect("historique vide impossible");
        assert!(empty_history.items.is_empty());
        assert_eq!(empty_history.total, 0);

        database.cleanup().await;
    }

    #[tokio::test]
    async fn game_history_searches_players_and_sorts() {
        let Some(database) = TestDatabase::create_migrated().await else {
            return;
        };
        let owner = seed_user(&database, "history-owner", 400).await;
        let alice = seed_user(&database, "history-alice", 400).await;
        let bob = seed_user(&database, "history-bob", 400).await;

        let games = [
            (Uuid::from_u128(1), 100, alice, 5),
            (Uuid::from_u128(2), 200, bob, 20),
            (Uuid::from_u128(3), 300, alice, -10),
        ];
        for (game_id, played_at, opponent, elo_change) in games {
            game::ActiveModel {
                id: Set(game_id),
                won_score: Set(13),
                lost_score: Set(8),
                recorded_by: Set(owner),
                played_at: Set(played_at),
            }
            .insert(&database.connection)
            .await
            .expect("insertion partie impossible");
            for (user_id, change) in [(owner, elo_change), (opponent, -elo_change)] {
                game_player::ActiveModel {
                    game_id: Set(game_id),
                    user_id: Set(user_id),
                    elo_change: Set(change),
                    won: Set(change > 0),
                }
                .insert(&database.connection)
                .await
                .expect("insertion participation impossible");
            }
        }

        let recent = super::get_game_history_with_conn(
            &database.connection,
            owner,
            String::new(),
            GameHistorySortMethod::MostRecent,
            0,
        )
        .await
        .expect("historique trié impossible");
        assert_eq!(
            recent
                .items
                .iter()
                .map(|game| game.elo_change)
                .collect::<Vec<_>>(),
            vec![-10, 20, 5]
        );

        let ancient = super::get_game_history_with_conn(
            &database.connection,
            owner,
            String::new(),
            GameHistorySortMethod::MostAncient,
            0,
        )
        .await
        .expect("historique trié impossible");
        assert_eq!(
            ancient
                .items
                .iter()
                .map(|game| game.elo_change)
                .collect::<Vec<_>>(),
            vec![5, 20, -10]
        );

        let most_gained = super::get_game_history_with_conn(
            &database.connection,
            owner,
            String::new(),
            GameHistorySortMethod::MostEloGained,
            0,
        )
        .await
        .expect("historique trié impossible");
        assert_eq!(
            most_gained
                .items
                .iter()
                .map(|game| game.elo_change)
                .collect::<Vec<_>>(),
            vec![20, 5, -10]
        );

        let least_gained = super::get_game_history_with_conn(
            &database.connection,
            owner,
            String::new(),
            GameHistorySortMethod::LeastEloGained,
            0,
        )
        .await
        .expect("historique trié impossible");
        assert_eq!(
            least_gained
                .items
                .iter()
                .map(|game| game.elo_change)
                .collect::<Vec<_>>(),
            vec![-10, 5, 20]
        );

        let by_alice = super::get_game_history_with_conn(
            &database.connection,
            owner,
            " alice ".to_string(),
            GameHistorySortMethod::MostAncient,
            0,
        )
        .await
        .expect("historique filtré impossible");
        assert_eq!(by_alice.total, 2);
        assert_eq!(
            by_alice
                .items
                .iter()
                .map(|game| game.elo_change)
                .collect::<Vec<_>>(),
            vec![5, -10]
        );

        let by_bob = super::get_game_history_with_conn(
            &database.connection,
            owner,
            "bob".to_string(),
            GameHistorySortMethod::MostRecent,
            0,
        )
        .await
        .expect("historique filtré impossible");
        assert_eq!(by_bob.total, 1);
        assert_eq!(by_bob.items[0].elo_change, 20);

        let out_of_range = super::get_game_history_with_conn(
            &database.connection,
            owner,
            "alice".to_string(),
            GameHistorySortMethod::MostRecent,
            99,
        )
        .await
        .expect("historique filtré hors bornes impossible");
        assert!(out_of_range.items.is_empty());
        assert_eq!(out_of_range.total, 2);
        assert_eq!(out_of_range.page, 99);

        database.cleanup().await;
    }

    #[tokio::test]
    async fn public_profile_and_history_are_scoped_to_requested_username() {
        let Some(database) = TestDatabase::create_migrated().await else {
            return;
        };
        let alice = seed_user(&database, "public-alice", 500).await;
        let bob = seed_user(&database, "public-bob", 400).await;
        let carol = seed_user(&database, "public-carol", 300).await;

        let first_game_id = Uuid::now_v7();
        let second_game_id = Uuid::now_v7();
        for (game_id, won, lost, played_at, recorded_by) in [
            (first_game_id, 13, 7, 100, alice),
            (second_game_id, 13, 5, 200, bob),
        ] {
            game::ActiveModel {
                id: Set(game_id),
                won_score: Set(won),
                lost_score: Set(lost),
                recorded_by: Set(recorded_by),
                played_at: Set(played_at),
            }
            .insert(&database.connection)
            .await
            .expect("insertion partie impossible");
        }
        for (game_id, user_id, elo_change, won) in [
            (first_game_id, alice, 20, true),
            (first_game_id, bob, -20, false),
            (second_game_id, bob, 15, true),
            (second_game_id, carol, -15, false),
        ] {
            game_player::ActiveModel {
                game_id: Set(game_id),
                user_id: Set(user_id),
                elo_change: Set(elo_change),
                won: Set(won),
            }
            .insert(&database.connection)
            .await
            .expect("insertion participation impossible");
        }

        let profile = crate::server::leaderboard::get_public_profile_with_conn(
            &database.connection,
            alice,
            "public-bob",
        )
        .await
        .expect("profil public impossible");
        assert_eq!(profile.username, "public-bob");
        assert_eq!(profile.elo, 400);
        assert_eq!(profile.rank, Some(2));
        assert!(profile.games_visible);

        let missing_profile = crate::server::leaderboard::get_public_profile_with_conn(
            &database.connection,
            alice,
            "absent-player",
        )
        .await;
        assert!(matches!(missing_profile, Err(AppError::NotFound { .. })));

        let history = crate::server::games::get_public_game_history_with_conn(
            &database.connection,
            alice,
            "public-bob",
            0,
        )
        .await
        .expect("historique public impossible");
        assert_eq!(history.total, 2);
        assert_eq!(history.items.len(), 2);
        assert_eq!(history.items[0].elo_change, 15);
        assert_eq!(history.items[0].lost_score, 5);
        assert_eq!(history.items[1].elo_change, -20);

        super::set_game_history_visibility_with_conn(&database.connection, bob, false)
            .await
            .expect("masquage de l'historique impossible");

        let hidden_for_alice = crate::server::leaderboard::get_public_profile_with_conn(
            &database.connection,
            alice,
            "public-bob",
        )
        .await
        .expect("profil public après masquage impossible");
        assert!(!hidden_for_alice.games_visible);
        assert_eq!(hidden_for_alice.games_played, profile.games_played);

        let hidden_history = crate::server::games::get_public_game_history_with_conn(
            &database.connection,
            alice,
            "public-bob",
            0,
        )
        .await
        .expect("historique masqué impossible");
        assert!(hidden_history.items.is_empty());
        assert_eq!(hidden_history.total, 0);

        // Le joueur voit toujours ses propres parties sur sa page utilisateur.
        let owner_profile = crate::server::leaderboard::get_public_profile_with_conn(
            &database.connection,
            bob,
            "public-bob",
        )
        .await
        .expect("profil du propriétaire impossible");
        assert!(owner_profile.games_visible);
        let owner_history = crate::server::games::get_public_game_history_with_conn(
            &database.connection,
            bob,
            "public-bob",
            0,
        )
        .await
        .expect("historique du propriétaire impossible");
        assert_eq!(owner_history.total, 2);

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
