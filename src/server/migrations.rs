//! Migrations SQL versionnées (D1).
//!
//! Le schéma de référence vit dans `migrations/*.sql`, embarqué dans le binaire
//! par `include_str!` dans l'ordre de `MIGRATIONS`. Le runner s'exécute au
//! démarrage (avant de servir la moindre requête, D2) sur une connexion dédiée à
//! une seule session physique (`max_connections(1)`), protégée par un verrou
//! consultatif PostgreSQL de session et validée par checksum SHA-256.

use std::{fmt, time::Duration};

use dioxus::logger::tracing;
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DatabaseTransaction, DbBackend,
    DbErr, RuntimeErr, Statement, TransactionTrait,
};
use sha2::{Digest, Sha256};

use crate::server::{config::PoolConfig, utils};

/// Clé fixe du verrou consultatif PostgreSQL (`pg_advisory_lock`) du runner.
pub(crate) const MIGRATION_LOCK_KEY: i64 = 0x4c42_5f6d_6967_0001;

const SCHEMA_MIGRATIONS_DDL: &str =
    "CREATE TABLE IF NOT EXISTS schema_migrations (version TEXT PRIMARY KEY, name TEXT NOT NULL, checksum TEXT NOT NULL, applied_at BIGINT NOT NULL)";

const D4_MUST_CHANGE_PASSWORD_SQL: &str =
    "ALTER TABLE user_creds ADD COLUMN IF NOT EXISTS must_change_password BOOLEAN NOT NULL DEFAULT FALSE";

/// Une migration SQL embarquée. Ne jamais modifier une migration déjà appliquée.
#[derive(Debug)]
pub(crate) struct Migration {
    pub version: &'static str,
    pub name: &'static str,
    pub sql: &'static str,
}

/// Liste ordonnée et exhaustive des migrations connues du binaire.
pub(crate) const MIGRATIONS: &[Migration] = &[
    Migration {
        version: "0001",
        name: "0001_baseline.sql",
        sql: include_str!("../../migrations/0001_baseline.sql"),
    },
    Migration {
        version: "0002",
        name: "0002_integrity_and_indexes.sql",
        sql: include_str!("../../migrations/0002_integrity_and_indexes.sql"),
    },
    Migration {
        version: "0003",
        name: "0003_game_history_visibility.sql",
        sql: include_str!("../../migrations/0003_game_history_visibility.sql"),
    },
    Migration {
        version: "0004",
        name: "0004_activity_logs_visibility_kind.sql",
        sql: include_str!("../../migrations/0004_activity_logs_visibility_kind.sql"),
    },
];

/// Erreur de migration, sûre à journaliser et à remonter au démarrage (sans URL, mot de passe, SQL brut ni PII).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationError(String);

impl MigrationError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    fn for_version(version: &str, cause: impl fmt::Display) -> Self {
        Self(format!("migration {version} en échec : {cause}"))
    }

    fn baseline(cause: impl fmt::Display) -> Self {
        Self(format!(
            "vérification baseline 0001_baseline échouée : {cause}"
        ))
    }
}

impl fmt::Display for MigrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MigrationError {}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AppliedMigration {
    version: String,
    name: String,
    checksum: String,
}

/// Calcule l'empreinte SHA-256 hexadécimale stable du contenu SQL exact.
fn sha256_hex(sql: &str) -> String {
    let digest = Sha256::digest(sql.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

fn describe_sqlx_error(sqlx_error: &sea_orm::sqlx::Error) -> Option<String> {
    use sea_orm::sqlx::Error as SqlxError;

    match sqlx_error {
        SqlxError::Database(database_error) => {
            let code = database_error
                .code()
                .map_or_else(|| "inconnu".to_string(), |code| code.to_string());
            let constraint = database_error
                .constraint()
                .map(|name| format!(", contrainte {name}"))
                .unwrap_or_default();
            let safe_message = redact_email_tokens(database_error.message());
            Some(format!("SQLSTATE {code}{constraint} : {safe_message}"))
        }
        SqlxError::Io(_) => Some("erreur d'E/S PostgreSQL".to_string()),
        SqlxError::Tls(_) => Some("erreur TLS PostgreSQL".to_string()),
        SqlxError::Protocol(_) => Some("erreur de protocole PostgreSQL".to_string()),
        SqlxError::PoolTimedOut => {
            Some("délai d'acquisition du pool PostgreSQL dépassé".to_string())
        }
        SqlxError::PoolClosed => Some("pool PostgreSQL fermé".to_string()),
        SqlxError::Configuration(_) => {
            Some("configuration de connexion PostgreSQL invalide".to_string())
        }
        SqlxError::WorkerCrashed => Some("worker PostgreSQL interrompu".to_string()),
        _ => None,
    }
}

/// Extrait un résumé d'erreur SQL sans texte de requête ni `DETAIL` (qui contient des valeurs de lignes).
pub(crate) fn describe_db_failure(error: &DbErr) -> String {
    if let DbErr::Query(RuntimeErr::SqlxError(sqlx_error))
    | DbErr::Exec(RuntimeErr::SqlxError(sqlx_error))
    | DbErr::Conn(RuntimeErr::SqlxError(sqlx_error)) = error
    {
        use std::ops::Deref;
        if let Some(summary) = describe_sqlx_error(sqlx_error.deref()) {
            return summary;
        }
    }

    let kind = match error {
        DbErr::ConnectionAcquire(_) => "connexion du pool indisponible",
        DbErr::Conn(_) => "erreur de connexion PostgreSQL",
        DbErr::Exec(_) => "échec d'exécution SQL",
        DbErr::Query(_) => "échec de requête SQL",
        _ => "erreur PostgreSQL",
    };
    kind.to_string()
}

fn redact_email_tokens(message: &str) -> String {
    let redacted = message
        .split_whitespace()
        .map(|token| {
            if token.contains('@') {
                "<email>"
            } else {
                token
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    redacted.chars().take(300).collect()
}

/// Valide que les migrations enregistrées forment un préfixe contigu de `migrations`
/// avec les mêmes noms et checksums SHA-256, et retourne les migrations restantes.
fn validate_applied<'a>(
    applied: &[AppliedMigration],
    migrations: &'a [Migration],
) -> Result<&'a [Migration], MigrationError> {
    let mut indices = Vec::with_capacity(applied.len());
    for row in applied {
        let Some((index, expected)) = migrations
            .iter()
            .enumerate()
            .find(|(_, migration)| migration.version == row.version)
        else {
            return Err(MigrationError::new(format!(
                "version de migration inconnue dans schema_migrations : {:?}",
                redact_email_tokens(&row.version)
            )));
        };

        if row.name != expected.name || row.checksum != sha256_hex(expected.sql) {
            return Err(MigrationError::for_version(
                expected.version,
                format!(
                    "checksum SHA-256 divergent (fichier {} modifié depuis son application ; ne jamais éditer une migration appliquée)",
                    expected.name
                ),
            ));
        }
        indices.push(index);
    }

    indices.sort_unstable();
    if applied.len() > migrations.len() || indices != (0..applied.len()).collect::<Vec<_>>() {
        return Err(MigrationError::new(
            "schema_migrations ne forme pas un préfixe contigu des migrations connues",
        ));
    }

    Ok(&migrations[applied.len()..])
}

/// Point d'entrée de production et de test : ouvre une connexion dédiée à une
/// seule session physique (`max_connections(1)`), y exécute toutes les migrations
/// sous verrou consultatif, puis ferme la connexion (libérant tout verrou restant).
///
/// `schema_search_path` permet à `test_support` d'isoler chaque test dans son propre
/// schéma ; en production il vaut `None` (le `search_path` de `DATABASE_URL`).
pub(crate) async fn run(
    database_url: &str,
    pool_config: &PoolConfig,
    schema_search_path: Option<&str>,
) -> Result<(), MigrationError> {
    let options = migration_connect_options(database_url, pool_config, schema_search_path);

    let migration_db = Database::connect(options).await.map_err(|error| {
        MigrationError::new(format!(
            "connexion PostgreSQL impossible pour les migrations : {}",
            describe_db_failure(&error)
        ))
    })?;

    let result = run_on_connection(&migration_db).await;
    // Ferme explicitement le pool et sa session unique avant de retourner :
    // sur erreur comme après succès, plus aucun verrou de session ne subsiste.
    let close_result = migration_db.close().await;
    match close_result {
        Ok(()) => result,
        Err(error) => {
            let close_error = MigrationError::new(format!(
                "fermeture de la session de migration impossible : {}",
                describe_db_failure(&error)
            ));
            if result.is_ok() {
                Err(close_error)
            } else {
                tracing::warn!(
                    cause = %describe_db_failure(&error),
                    "Fermeture de la session de migration impossible après échec"
                );
                result
            }
        }
    }
}

fn migration_connect_options(
    database_url: &str,
    pool_config: &PoolConfig,
    schema_search_path: Option<&str>,
) -> ConnectOptions {
    // Délai effectif unique : SeaORM mappe `connect_timeout` sur l'acquire_timeout
    // sqlx puis l'écrase avec `acquire_timeout`.
    let effective_timeout = pool_config.connect_timeout.min(pool_config.acquire_timeout);
    let mut options = ConnectOptions::new(database_url.to_string());
    options
        .max_connections(1)
        .min_connections(1)
        .connect_timeout(effective_timeout)
        .acquire_timeout(effective_timeout)
        // Pas de `statement_timeout`, `idle_timeout` ni `max_lifetime` sur la session
        // de migration : le verrou consultatif et le DDL transactionnel doivent pouvoir
        // attendre/finir sans annulation, et la session physique unique qui détient le
        // verrou ne doit jamais être recyclée en cours d'exécution.
        .idle_timeout(None::<Duration>)
        .max_lifetime(None::<Duration>)
        // Ne pas pinger/remplacer silencieusement la session unique : si elle est
        // perdue pendant la migration, l'erreur doit interrompre le runner au lieu
        // de continuer sur une nouvelle session sans le verrou consultatif.
        .test_before_acquire(false)
        .sqlx_logging(false);
    if let Some(schema) = schema_search_path {
        options.set_schema_search_path(schema);
    }
    options
}

/// Exécute le verrou et le pipeline de migrations sur une connexion de pool
/// dimensionnée à **une** connexion maximale (`max_connections(1)`).
async fn run_on_connection(conn: &DatabaseConnection) -> Result<(), MigrationError> {
    conn.query_one_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT pg_advisory_lock($1)",
        [MIGRATION_LOCK_KEY.into()],
    ))
    .await
    .map_err(|error| {
        MigrationError::new(format!(
            "acquisition du verrou consultatif de migration impossible : {}",
            describe_db_failure(&error)
        ))
    })?;

    let inner = run_locked(conn).await;

    match inner {
        Ok(()) => {
            let row = conn
                .query_one_raw(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "SELECT pg_advisory_unlock($1) AS unlocked",
                    [MIGRATION_LOCK_KEY.into()],
                ))
                .await
                .map_err(|error| {
                    MigrationError::new(format!(
                        "libération du verrou consultatif de migration impossible : {}",
                        describe_db_failure(&error)
                    ))
                })?;
            let unlocked = row
                .and_then(|row| row.try_get::<bool>("", "unlocked").ok())
                .unwrap_or(false);
            if unlocked {
                Ok(())
            } else {
                Err(MigrationError::new(
                    "le verrou consultatif de migration n'a pas été libéré sur cette session",
                ))
            }
        }
        Err(error) => {
            // La fermeture de la session dédiée par `run` libère le verrou de session.
            Err(error)
        }
    }
}

async fn run_locked(conn: &DatabaseConnection) -> Result<(), MigrationError> {
    let Some(baseline) = MIGRATIONS.first().filter(|m| m.version == "0001") else {
        return Err(MigrationError::new(
            "la première migration connue doit être 0001_baseline",
        ));
    };

    let has_migration_table = relation_exists(conn, "schema_migrations").await?;
    let applied = if has_migration_table {
        load_applied(conn).await?
    } else {
        Vec::new()
    };
    let has_users = relation_exists(conn, "users").await?;

    let pending: &[Migration] = if applied.is_empty() && has_users {
        mark_existing_baseline(conn, baseline).await?;
        MIGRATIONS.get(1..).unwrap_or(&[])
    } else {
        validate_applied(&applied, MIGRATIONS)?
    };

    for migration in pending {
        apply_migration(conn, migration).await?;
    }

    Ok(())
}

/// `true` si la relation (table, vue ou index) existe dans le `search_path` courant.
async fn relation_exists(conn: &impl ConnectionTrait, name: &str) -> Result<bool, MigrationError> {
    let row = conn
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT to_regclass($1) IS NOT NULL AS present",
            [name.into()],
        ))
        .await
        .map_err(|error| MigrationError::new(describe_db_failure(&error)))?
        .ok_or_else(|| MigrationError::new("réponse vide de to_regclass"))?;
    row.try_get::<bool>("", "present")
        .map_err(|error| MigrationError::new(describe_db_failure(&error)))
}

async fn load_applied(
    conn: &impl ConnectionTrait,
) -> Result<Vec<AppliedMigration>, MigrationError> {
    let rows = conn
        .query_all_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT version, name, checksum FROM schema_migrations ORDER BY version ASC",
        ))
        .await
        .map_err(|error| MigrationError::new(describe_db_failure(&error)))?;

    rows.into_iter()
        .map(|row| {
            Ok(AppliedMigration {
                version: row
                    .try_get::<String>("", "version")
                    .map_err(|error| MigrationError::new(describe_db_failure(&error)))?,
                name: row
                    .try_get::<String>("", "name")
                    .map_err(|error| MigrationError::new(describe_db_failure(&error)))?,
                checksum: row
                    .try_get::<String>("", "checksum")
                    .map_err(|error| MigrationError::new(describe_db_failure(&error)))?,
            })
        })
        .collect()
}

/// Base existante sans `schema_migrations` rempli : convergence D4 idempotente,
/// vérification complète de la baseline, puis création de `schema_migrations` et
/// ligne `0001` dans **une seule transaction**, sans rejouer le DDL de `0001`.
async fn mark_existing_baseline(
    conn: &DatabaseConnection,
    baseline: &'static Migration,
) -> Result<(), MigrationError> {
    let transaction = conn.begin().await.map_err(|error| {
        MigrationError::for_version(baseline.version, describe_db_failure(&error))
    })?;

    let outcome = baseline_mark_in_tx(&transaction, baseline).await;
    finish_transaction(transaction, outcome, baseline.version).await
}

async fn baseline_mark_in_tx(
    txn: &DatabaseTransaction,
    baseline: &'static Migration,
) -> Result<(), MigrationError> {
    txn.execute_unprepared(D4_MUST_CHANGE_PASSWORD_SQL)
        .await
        .map_err(|error| {
            MigrationError::baseline(format!(
                "ajout idempotent de user_creds.must_change_password impossible : {}",
                describe_db_failure(&error)
            ))
        })?;

    verify_baseline_schema(txn).await?;

    txn.execute_unprepared(SCHEMA_MIGRATIONS_DDL)
        .await
        .map_err(|error| {
            MigrationError::for_version(baseline.version, describe_db_failure(&error))
        })?;

    insert_migration_row(txn, baseline).await
}

/// Applique une migration en attente dans sa propre transaction et y enregistre
/// sa ligne `schema_migrations` avant `COMMIT`.
async fn apply_migration(
    conn: &DatabaseConnection,
    migration: &'static Migration,
) -> Result<(), MigrationError> {
    let transaction = conn.begin().await.map_err(|error| {
        MigrationError::for_version(migration.version, describe_db_failure(&error))
    })?;

    let outcome = apply_migration_in_tx(&transaction, migration).await;
    finish_transaction(transaction, outcome, migration.version).await?;

    tracing::info!(
        version = migration.version,
        name = migration.name,
        "Migration PostgreSQL appliquée"
    );
    Ok(())
}

async fn apply_migration_in_tx(
    txn: &DatabaseTransaction,
    migration: &Migration,
) -> Result<(), MigrationError> {
    txn.execute_unprepared(SCHEMA_MIGRATIONS_DDL)
        .await
        .map_err(|error| {
            MigrationError::for_version(migration.version, describe_db_failure(&error))
        })?;

    txn.execute_unprepared(migration.sql)
        .await
        .map_err(|error| {
            MigrationError::for_version(migration.version, describe_db_failure(&error))
        })?;

    insert_migration_row(txn, migration).await
}

async fn insert_migration_row(
    txn: &DatabaseTransaction,
    migration: &Migration,
) -> Result<(), MigrationError> {
    let applied_at = utils::current_time_secs() as i64;

    txn.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO schema_migrations (version, name, checksum, applied_at) VALUES ($1, $2, $3, $4)",
        [
            migration.version.into(),
            migration.name.into(),
            sha256_hex(migration.sql).into(),
            applied_at.into(),
        ],
    ))
    .await
    .map_err(|error| MigrationError::for_version(migration.version, describe_db_failure(&error)))?;

    Ok(())
}

async fn finish_transaction(
    transaction: DatabaseTransaction,
    outcome: Result<(), MigrationError>,
    version: &str,
) -> Result<(), MigrationError> {
    match outcome {
        Ok(()) => transaction
            .commit()
            .await
            .map_err(|error| MigrationError::for_version(version, describe_db_failure(&error))),
        Err(error) => {
            if let Err(rollback_error) = transaction.rollback().await {
                tracing::warn!(
                    version,
                    cause = %describe_db_failure(&rollback_error),
                    "Échec du rollback d'une migration"
                );
            }
            Err(error)
        }
    }
}

struct ExpectedColumn {
    name: &'static str,
    data_type: &'static str,
    not_null: bool,
    generated_expr: Option<&'static str>,
}

impl ExpectedColumn {
    const fn column(name: &'static str, data_type: &'static str) -> Self {
        Self {
            name,
            data_type,
            not_null: true,
            generated_expr: None,
        }
    }

    const fn nullable(name: &'static str, data_type: &'static str) -> Self {
        Self {
            name,
            data_type,
            not_null: false,
            generated_expr: None,
        }
    }

    const fn generated(
        name: &'static str,
        data_type: &'static str,
        expression: &'static str,
    ) -> Self {
        Self {
            name,
            data_type,
            not_null: false,
            generated_expr: Some(expression),
        }
    }
}

const BASELINE_COLUMNS: &[(&str, &[ExpectedColumn])] = &[
    (
        "users",
        &[
            ExpectedColumn::column("id", "uuid"),
            ExpectedColumn::column("email", "text"),
            ExpectedColumn::column("username", "text"),
            ExpectedColumn::column("member_since", "bigint"),
            ExpectedColumn::column("elo", "bigint"),
            ExpectedColumn::column("best_elo", "bigint"),
            ExpectedColumn::column("games_played", "bigint"),
            ExpectedColumn::column("games_won", "bigint"),
            ExpectedColumn::generated("games_lost", "bigint", "(games_played - games_won)"),
            ExpectedColumn::generated(
                "win_ratio",
                "double precision",
                "CASE WHEN (games_played > 0) THEN (((games_won)::double precision * (100.0)::double precision) / (games_played)::double precision) ELSE (0.0)::double precision END",
            ),
            ExpectedColumn::column("role", "text"),
            ExpectedColumn::column("status", "text"),
            ExpectedColumn::nullable("suspended_until", "bigint"),
            ExpectedColumn::nullable("status_reason", "text"),
            ExpectedColumn::nullable("moderated_at", "bigint"),
            ExpectedColumn::nullable("moderated_by", "uuid"),
        ],
    ),
    (
        "games",
        &[
            ExpectedColumn::column("id", "uuid"),
            ExpectedColumn::column("won_score", "bigint"),
            ExpectedColumn::column("lost_score", "bigint"),
            ExpectedColumn::column("recorded_by", "uuid"),
            ExpectedColumn::column("played_at", "bigint"),
        ],
    ),
    (
        "game_players",
        &[
            ExpectedColumn::column("game_id", "uuid"),
            ExpectedColumn::column("user_id", "uuid"),
            ExpectedColumn::column("elo_change", "bigint"),
            ExpectedColumn::column("won", "boolean"),
        ],
    ),
    (
        "sessions",
        &[
            ExpectedColumn::column("id", "uuid"),
            ExpectedColumn::column("user_id", "uuid"),
            ExpectedColumn::column("expires_at", "bigint"),
        ],
    ),
    (
        "user_creds",
        &[
            ExpectedColumn::column("id", "uuid"),
            ExpectedColumn::column("user_id", "uuid"),
            ExpectedColumn::column("password_hash", "text"),
            ExpectedColumn::column("must_change_password", "boolean"),
        ],
    ),
    (
        "activity_logs",
        &[
            ExpectedColumn::column("id", "uuid"),
            ExpectedColumn::column("user_id", "uuid"),
            ExpectedColumn::column("kind", "text"),
            ExpectedColumn::column("description", "text"),
            ExpectedColumn::column("created_at", "bigint"),
        ],
    ),
    (
        "audit_logs",
        &[
            ExpectedColumn::column("id", "uuid"),
            ExpectedColumn::nullable("actor_id", "uuid"),
            ExpectedColumn::column("actor_username", "text"),
            ExpectedColumn::nullable("target_user_id", "uuid"),
            ExpectedColumn::nullable("target_username", "text"),
            ExpectedColumn::nullable("target_game_id", "uuid"),
            ExpectedColumn::column("action", "text"),
            ExpectedColumn::column("details", "text"),
            ExpectedColumn::column("created_at", "bigint"),
        ],
    ),
];

struct ExpectedConstraint {
    name: &'static str,
    kind: &'static str,
    definition: &'static str,
    alternate_definition: Option<&'static str>,
}

impl ExpectedConstraint {
    const fn new(name: &'static str, kind: &'static str, definition: &'static str) -> Self {
        Self {
            name,
            kind,
            definition,
            alternate_definition: None,
        }
    }

    const fn with_alternate_definition(mut self, definition: &'static str) -> Self {
        self.alternate_definition = Some(definition);
        self
    }
}

const BASELINE_CONSTRAINTS: &[(&str, &[ExpectedConstraint])] = &[
    (
        "users",
        &[
            ExpectedConstraint::new("users_pkey", "p", "PRIMARY KEY (id)"),
            ExpectedConstraint::new("users_email_unique", "u", "UNIQUE (email)"),
            ExpectedConstraint::new("users_username_unique", "u", "UNIQUE (username)"),
            ExpectedConstraint::new(
                "users_moderated_by_fkey",
                "f",
                "FOREIGN KEY (moderated_by) REFERENCES users(id) ON DELETE SET NULL",
            ),
            ExpectedConstraint::new(
                "users_email_format",
                "c",
                r#"CHECK ((email ~ '^[^@[:space:]]+@[^@[:space:]]+\.[^@[:space:]]+$'::text))"#,
            ),
            ExpectedConstraint::new(
                "users_username_length",
                "c",
                "CHECK (((char_length(username) >= 3) AND (char_length(username) <= 32)))",
            ),
            ExpectedConstraint::new("users_elo_positive", "c", "CHECK ((elo >= 0))"),
            ExpectedConstraint::new("users_best_elo_positive", "c", "CHECK ((best_elo >= 0))"),
            ExpectedConstraint::new(
                "users_best_elo_at_least_current",
                "c",
                "CHECK ((best_elo >= elo))",
            ),
            ExpectedConstraint::new(
                "users_games_positive",
                "c",
                "CHECK ((games_played >= 0))",
            ),
            ExpectedConstraint::new(
                "users_wins_valid",
                "c",
                "CHECK (((games_won >= 0) AND (games_won <= games_played)))",
            ),
            ExpectedConstraint::new(
                "users_role_valid",
                "c",
                "CHECK ((role = ANY (ARRAY['user'::text, 'admin'::text])))",
            ),
            ExpectedConstraint::new(
                "users_status_valid",
                "c",
                "CHECK ((status = ANY (ARRAY['active'::text, 'suspended'::text, 'banned'::text])))",
            ),
            ExpectedConstraint::new(
                "users_suspended_until_positive",
                "c",
                "CHECK (((suspended_until IS NULL) OR (suspended_until > 0)))",
            ),
        ],
    ),
    (
        "games",
        &[
            ExpectedConstraint::new("games_pkey", "p", "PRIMARY KEY (id)"),
            ExpectedConstraint::new(
                "games_recorded_by_fkey",
                "f",
                "FOREIGN KEY (recorded_by) REFERENCES users(id) ON DELETE RESTRICT",
            ),
            ExpectedConstraint::new(
                "games_scores_valid",
                "c",
                "CHECK ((((won_score >= 0) AND (won_score <= 13)) AND ((lost_score >= 0) AND (lost_score <= 13)) AND (won_score > lost_score)))",
            ),
        ],
    ),
    (
        "game_players",
        &[
            ExpectedConstraint::new(
                "game_players_pkey",
                "p",
                "PRIMARY KEY (game_id, user_id)",
            ),
            ExpectedConstraint::new(
                "game_players_game_id_fkey",
                "f",
                "FOREIGN KEY (game_id) REFERENCES games(id) ON DELETE CASCADE",
            ),
            ExpectedConstraint::new(
                "game_players_user_id_fkey",
                "f",
                "FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE RESTRICT",
            ),
        ],
    ),
    (
        "sessions",
        &[
            ExpectedConstraint::new("sessions_pkey", "p", "PRIMARY KEY (id)"),
            ExpectedConstraint::new(
                "sessions_user_id_fkey",
                "f",
                "FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE",
            ),
            ExpectedConstraint::new(
                "sessions_expires_at_positive",
                "c",
                "CHECK ((expires_at > 0))",
            ),
        ],
    ),
    (
        "user_creds",
        &[
            ExpectedConstraint::new("user_creds_pkey", "p", "PRIMARY KEY (id)"),
            ExpectedConstraint::new("user_creds_user_id_key", "u", "UNIQUE (user_id)"),
            ExpectedConstraint::new(
                "user_creds_user_id_fkey",
                "f",
                "FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE",
            ),
            ExpectedConstraint::new(
                "user_creds_password_hash_valid",
                "c",
                r#"CHECK ((password_hash ~~ '$argon2%'::text))"#,
            ),
        ],
    ),
    (
        "activity_logs",
        &[
            ExpectedConstraint::new("activity_logs_pkey", "p", "PRIMARY KEY (id)"),
            ExpectedConstraint::new(
                "activity_logs_user_id_fkey",
                "f",
                "FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE",
            ),
            ExpectedConstraint::new(
                "activity_logs_kind_valid",
                "c",
                "CHECK ((kind = ANY (ARRAY['login'::text, 'logout'::text, 'game_recorded'::text, 'username_changed'::text, 'password_changed'::text, 'sanction'::text])))",
            )
            .with_alternate_definition(
                "CHECK ((kind = ANY (ARRAY['login'::text, 'logout'::text, 'game_recorded'::text, 'username_changed'::text, 'password_changed'::text, 'game_history_visibility_changed'::text, 'sanction'::text])))",
            ),
        ],
    ),
    (
        "audit_logs",
        &[
            ExpectedConstraint::new("audit_logs_pkey", "p", "PRIMARY KEY (id)"),
            ExpectedConstraint::new(
                "audit_logs_actor_id_fkey",
                "f",
                "FOREIGN KEY (actor_id) REFERENCES users(id) ON DELETE SET NULL",
            ),
            ExpectedConstraint::new(
                "audit_logs_target_user_id_fkey",
                "f",
                "FOREIGN KEY (target_user_id) REFERENCES users(id) ON DELETE SET NULL",
            ),
        ],
    ),
];

struct ExpectedIndex {
    name: &'static str,
    columns: &'static str,
}

impl ExpectedIndex {
    const fn new(name: &'static str, columns: &'static str) -> Self {
        Self { name, columns }
    }
}

const BASELINE_INDEXES: &[(&str, &[ExpectedIndex])] = &[
    (
        "users",
        &[
            ExpectedIndex::new("users_leaderboard_elo_idx", "(elo DESC, games_played DESC)"),
            ExpectedIndex::new(
                "users_leaderboard_games_played_idx",
                "(games_played DESC, elo DESC)",
            ),
            ExpectedIndex::new(
                "users_leaderboard_games_won_idx",
                "(games_won DESC, elo DESC)",
            ),
            ExpectedIndex::new("users_win_ratio_idx", "(win_ratio DESC, elo DESC)"),
            ExpectedIndex::new("users_role_idx", "(role)"),
            ExpectedIndex::new("users_status_idx", "(status)"),
        ],
    ),
    (
        "games",
        &[ExpectedIndex::new(
            "games_played_at_idx",
            "(played_at DESC)",
        )],
    ),
    (
        "game_players",
        &[ExpectedIndex::new(
            "game_players_user_id_idx",
            "(user_id, game_id)",
        )],
    ),
    (
        "sessions",
        &[
            ExpectedIndex::new("sessions_user_id_idx", "(user_id)"),
            ExpectedIndex::new("sessions_expires_at_idx", "(expires_at)"),
        ],
    ),
    (
        "activity_logs",
        &[
            ExpectedIndex::new("activity_logs_user_time_idx", "(user_id, created_at DESC)"),
            ExpectedIndex::new("activity_logs_time_idx", "(created_at DESC)"),
        ],
    ),
    (
        "audit_logs",
        &[
            ExpectedIndex::new("audit_logs_time_idx", "(created_at DESC)"),
            ExpectedIndex::new(
                "audit_logs_target_user_idx",
                "(target_user_id, created_at DESC)",
            ),
            ExpectedIndex::new(
                "audit_logs_target_game_idx",
                "(target_game_id, created_at DESC)",
            ),
        ],
    ),
];

fn normalize_sql_whitespace(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Vérifie le schéma baseline attendu dans le `search_path` courant : tables,
/// colonnes (types, `NOT NULL`, expressions générées, défaut de
/// `must_change_password`), contraintes/FK/CHECK, index, fonction et déclencheur
/// `users_sync_best_elo` actif. Ne modifie ni ne supprime aucune donnée.
async fn verify_baseline_schema(conn: &impl ConnectionTrait) -> Result<(), MigrationError> {
    for (table, expected_columns) in BASELINE_COLUMNS {
        let rows = conn
            .query_all_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                r#"
                SELECT a.attname AS name,
                       format_type(a.atttypid, a.atttypmod) AS data_type,
                       a.attnotnull AS not_null,
                       (a.attgenerated = 's') AS generated,
                       CASE WHEN a.attgenerated = 's'
                            THEN pg_get_expr(d.adbin, d.adrelid) ELSE NULL END AS generated_expr,
                       CASE WHEN a.attname = 'must_change_password'
                            THEN pg_get_expr(d.adbin, d.adrelid) ELSE NULL END AS default_expr
                FROM pg_attribute a
                LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
                WHERE a.attrelid = to_regclass($1) AND a.attnum > 0 AND NOT a.attisdropped
                "#,
                [(*table).into()],
            ))
            .await
            .map_err(|error| MigrationError::baseline(describe_db_failure(&error)))?;

        if rows.is_empty() {
            return Err(MigrationError::baseline(format!(
                "table attendue absente : {table}"
            )));
        }

        for expected in *expected_columns {
            let found = rows.iter().find_map(|row| {
                let name = row.try_get::<String>("", "name").ok()?;
                (name == expected.name).then_some(row)
            });
            let Some(found) = found else {
                return Err(MigrationError::baseline(format!(
                    "colonne attendue absente : {table}.{}",
                    expected.name
                )));
            };
            let data_type = found
                .try_get::<String>("", "data_type")
                .map_err(|error| MigrationError::baseline(describe_db_failure(&error)))?;
            let not_null = found
                .try_get::<bool>("", "not_null")
                .map_err(|error| MigrationError::baseline(describe_db_failure(&error)))?;
            let generated = found
                .try_get::<bool>("", "generated")
                .map_err(|error| MigrationError::baseline(describe_db_failure(&error)))?;
            let generated_expr = found
                .try_get::<Option<String>>("", "generated_expr")
                .map_err(|error| MigrationError::baseline(describe_db_failure(&error)))?;

            if data_type != expected.data_type
                || not_null != expected.not_null
                || generated != expected.generated_expr.is_some()
            {
                return Err(MigrationError::baseline(format!(
                    "colonne {table}.{} non conforme à la baseline (type {data_type}, NOT NULL {not_null}, générée {generated})",
                    expected.name
                )));
            }

            if let Some(expected_expr) = expected.generated_expr {
                let actual_expr = generated_expr
                    .as_deref()
                    .map(normalize_sql_whitespace)
                    .unwrap_or_default();
                if actual_expr != expected_expr {
                    return Err(MigrationError::baseline(format!(
                        "colonne générée {table}.{} non conforme à la baseline",
                        expected.name
                    )));
                }
            }

            if table == &"user_creds" && expected.name == "must_change_password" {
                let default_expr = found
                    .try_get::<Option<String>>("", "default_expr")
                    .map_err(|error| MigrationError::baseline(describe_db_failure(&error)))?;
                if default_expr.as_deref() != Some("false") {
                    return Err(MigrationError::baseline(
                        "colonne user_creds.must_change_password sans défaut FALSE",
                    ));
                }
            }
        }
    }

    for (table, expected_constraints) in BASELINE_CONSTRAINTS {
        let rows = conn
            .query_all_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                r#"
                SELECT c.conname AS name,
                       c.contype::text AS kind,
                       pg_get_constraintdef(c.oid) AS definition
                FROM pg_constraint c
                WHERE c.conrelid = to_regclass($1)
                "#,
                [(*table).into()],
            ))
            .await
            .map_err(|error| MigrationError::baseline(describe_db_failure(&error)))?;

        for expected in *expected_constraints {
            let found = rows.iter().find_map(|row| {
                let name = row.try_get::<String>("", "name").ok()?;
                (name == expected.name).then_some(row)
            });
            let Some(found) = found else {
                return Err(MigrationError::baseline(format!(
                    "contrainte attendue absente : {table}.{}",
                    expected.name
                )));
            };
            let kind = found
                .try_get::<String>("", "kind")
                .map_err(|error| MigrationError::baseline(describe_db_failure(&error)))?;
            let definition = found
                .try_get::<String>("", "definition")
                .map_err(|error| MigrationError::baseline(describe_db_failure(&error)))?;
            let normalized = normalize_sql_whitespace(&definition);
            let matches_definition = normalized == expected.definition
                || expected
                    .alternate_definition
                    .is_some_and(|alternate| normalized == alternate);
            if kind != expected.kind || !matches_definition {
                return Err(MigrationError::baseline(format!(
                    "contrainte {table}.{} non conforme à la baseline",
                    expected.name
                )));
            }
        }
    }

    for (table, expected_indexes) in BASELINE_INDEXES {
        for expected in *expected_indexes {
            let row = conn
                .query_one_raw(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    r#"
                    SELECT indexdef
                    FROM pg_indexes
                    WHERE schemaname = current_schema()
                      AND tablename = $1
                      AND indexname = $2
                    "#,
                    [(*table).into(), expected.name.into()],
                ))
                .await
                .map_err(|error| MigrationError::baseline(describe_db_failure(&error)))?;
            let Some(row) = row else {
                return Err(MigrationError::baseline(format!(
                    "index attendu absent : {table}.{}",
                    expected.name
                )));
            };
            let indexdef = row
                .try_get::<String>("", "indexdef")
                .map_err(|error| MigrationError::baseline(describe_db_failure(&error)))?;
            let normalized = normalize_sql_whitespace(&indexdef);
            let expected_tail = format!("USING btree {}", expected.columns);
            if !normalized.starts_with("CREATE INDEX ") || !normalized.ends_with(&expected_tail) {
                return Err(MigrationError::baseline(format!(
                    "index {table}.{} non conforme à la baseline",
                    expected.name
                )));
            }
        }
    }

    let trigger_rows = conn
        .query_all_raw(Statement::from_string(
            DbBackend::Postgres,
            r#"
            SELECT t.tgenabled::text AS enabled,
                   pg_get_triggerdef(t.oid) AS trigger_def,
                   p.prosrc AS function_body,
                   l.lanname AS language,
                   (p.prorettype = 'trigger'::regtype) AS returns_trigger
            FROM pg_trigger t
            JOIN pg_proc p ON p.oid = t.tgfoid
            JOIN pg_language l ON l.oid = p.prolang
            WHERE t.tgrelid = to_regclass('users')
              AND t.tgname = 'users_sync_best_elo'
              AND p.proname = 'users_sync_best_elo'
              AND NOT t.tgisinternal
            "#,
        ))
        .await
        .map_err(|error| MigrationError::baseline(describe_db_failure(&error)))?;
    if trigger_rows.len() != 1 {
        return Err(MigrationError::baseline(
            "déclencheur users_sync_best_elo absent ou dupliqué sur users",
        ));
    }
    let trigger = &trigger_rows[0];
    let enabled = trigger
        .try_get::<String>("", "enabled")
        .map_err(|error| MigrationError::baseline(describe_db_failure(&error)))?;
    if !matches!(enabled.as_str(), "O" | "A") {
        return Err(MigrationError::baseline(
            "déclencheur users_sync_best_elo désactivé sur users",
        ));
    }
    let trigger_def = trigger
        .try_get::<String>("", "trigger_def")
        .map_err(|error| MigrationError::baseline(describe_db_failure(&error)))?;
    let trigger_def = normalize_sql_whitespace(&trigger_def);
    if !trigger_def.contains("BEFORE INSERT OR UPDATE OF elo ON ")
        || !trigger_def.ends_with("FOR EACH ROW EXECUTE FUNCTION users_sync_best_elo()")
    {
        return Err(MigrationError::baseline(
            "déclencheur users_sync_best_elo non conforme à la baseline",
        ));
    }
    let language = trigger
        .try_get::<String>("", "language")
        .map_err(|error| MigrationError::baseline(describe_db_failure(&error)))?;
    let returns_trigger = trigger
        .try_get::<bool>("", "returns_trigger")
        .map_err(|error| MigrationError::baseline(describe_db_failure(&error)))?;
    let function_body = trigger
        .try_get::<String>("", "function_body")
        .map_err(|error| MigrationError::baseline(describe_db_failure(&error)))?;
    let expected_body = normalize_sql_whitespace(
        "BEGIN NEW.best_elo := GREATEST(NEW.best_elo, NEW.elo); RETURN NEW; END;",
    );
    if language != "plpgsql"
        || !returns_trigger
        || normalize_sql_whitespace(&function_body) != expected_body
    {
        return Err(MigrationError::baseline(
            "fonction users_sync_best_elo non conforme à la baseline",
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{ops::Deref, time::Duration};

    use sea_orm::{
        ColumnTrait, ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend,
        DbErr, EntityTrait, QueryFilter, QuerySelect, SqlErr, Statement, TransactionTrait,
    };
    use uuid::Uuid;

    use super::{
        migration_connect_options, sha256_hex, validate_applied, verify_baseline_schema,
        AppliedMigration, MIGRATIONS, MIGRATION_LOCK_KEY,
    };
    use crate::server::{config::PoolConfig, entities::user, test_support::TestDatabase};

    fn applied_of(index: usize) -> AppliedMigration {
        let migration = &MIGRATIONS[index];
        AppliedMigration {
            version: migration.version.to_string(),
            name: migration.name.to_string(),
            checksum: sha256_hex(migration.sql),
        }
    }

    #[test]
    fn embedded_migrations_are_ordered_and_sha256_is_stable() {
        assert!(!MIGRATIONS.is_empty());
        assert_eq!(MIGRATIONS[0].version, "0001");
        assert_eq!(MIGRATIONS[0].name, "0001_baseline.sql");
        for pair in MIGRATIONS.windows(2) {
            assert!(pair[0].version < pair[1].version);
        }
        for migration in MIGRATIONS {
            assert!(migration.sql.len() > 100);
            let checksum = sha256_hex(migration.sql);
            assert_eq!(checksum.len(), 64);
            assert!(checksum
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));
        }
        assert_ne!(sha256_hex("SELECT 1"), sha256_hex("SELECT 2"));
    }

    #[test]
    fn migration_connect_options_pin_single_session_without_ping() {
        let pool = PoolConfig {
            max_connections: 25,
            min_connections: 3,
            connect_timeout: Duration::from_secs(3),
            acquire_timeout: Duration::from_secs(7),
            idle_timeout: Duration::from_secs(120),
            max_lifetime: Duration::from_secs(900),
            statement_timeout: Duration::from_secs(45),
        };
        let options = migration_connect_options(
            "postgres://user:pass@127.0.0.1/db",
            &pool,
            Some("test_schema"),
        );
        assert_eq!(options.get_max_connections(), Some(1));
        assert_eq!(options.get_min_connections(), Some(1));
        assert_eq!(options.get_connect_timeout(), Some(Duration::from_secs(3)));
        assert_eq!(options.get_acquire_timeout(), Some(Duration::from_secs(3)));
        assert_eq!(options.get_idle_timeout(), Some(None));
        assert_eq!(options.get_max_lifetime(), Some(None));
        assert!(!options.get_test_before_acquire());
        assert!(!options.get_sqlx_logging());
    }

    #[test]
    fn validate_applied_accepts_only_matching_contiguous_prefixes() {
        assert_eq!(
            validate_applied(&[], MIGRATIONS)
                .expect("aucune migration appliquée")
                .len(),
            MIGRATIONS.len()
        );

        let one = vec![applied_of(0)];
        let pending = validate_applied(&one, MIGRATIONS).expect("préfixe 0001 valide");
        assert_eq!(pending.len(), MIGRATIONS.len() - 1);
        assert_eq!(pending[0].version, "0002");

        let all: Vec<_> = (0..MIGRATIONS.len()).map(applied_of).collect();
        assert!(validate_applied(&all, MIGRATIONS)
            .expect("toutes appliquées")
            .is_empty());
    }

    #[test]
    fn validate_applied_rejects_checksum_drift_unknown_and_gap() {
        let mut drifted = vec![applied_of(0)];
        drifted[0].checksum = "0".repeat(64);
        let error = validate_applied(&drifted, MIGRATIONS).expect_err("drift refusé");
        assert!(error.to_string().contains("0001"));
        assert!(error.to_string().contains("SHA-256"));

        let mut wrong_name = vec![applied_of(0)];
        wrong_name[0].name = "autre.sql".to_string();
        assert!(validate_applied(&wrong_name, MIGRATIONS).is_err());

        let unknown = vec![
            applied_of(0),
            AppliedMigration {
                version: "9999".to_string(),
                name: "9999_unknown.sql".to_string(),
                checksum: "abc".to_string(),
            },
        ];
        let error = validate_applied(&unknown, MIGRATIONS).expect_err("version inconnue refusée");
        assert!(error.to_string().contains("9999"));

        // Trou dans le préfixe : 0002 présente sans 0001 (ou version non préfixe).
        let gap = vec![applied_of(1)];
        assert!(validate_applied(&gap, MIGRATIONS).is_err());
    }

    #[test]
    fn redact_email_tokens_hides_email_values() {
        let redacted = super::redact_email_tokens("token alice@example.com fin");
        assert!(!redacted.contains("alice@example.com"));
        assert!(redacted.contains("<email>"));
    }

    #[test]
    fn describe_db_failure_summarizes_connection_errors_without_leaking_url() {
        let pooled = DbErr::Conn(sea_orm::RuntimeErr::SqlxError(std::sync::Arc::new(
            sea_orm::sqlx::Error::PoolTimedOut,
        )));
        let summary = super::describe_db_failure(&pooled);
        assert!(summary.contains("pool"), "résumé : {summary}");

        let internal = DbErr::Conn(sea_orm::RuntimeErr::Internal(
            "postgres://user:super-secret@127.0.0.1/db".to_string(),
        ));
        let summary = super::describe_db_failure(&internal);
        assert!(summary.contains("connexion"), "résumé : {summary}");
        assert!(!summary.contains("super-secret"));
        assert!(!summary.contains("postgres://"));
    }

    async fn migration_rows(conn: &impl ConnectionTrait) -> Vec<(String, String, String, i64)> {
        let rows = conn
            .query_all_raw(Statement::from_string(
                DbBackend::Postgres,
                "SELECT version, name, checksum, applied_at FROM schema_migrations ORDER BY version ASC",
            ))
            .await
            .expect("lecture de schema_migrations impossible");
        rows.into_iter()
            .map(|row| {
                (
                    row.try_get("", "version").expect("version"),
                    row.try_get("", "name").expect("name"),
                    row.try_get("", "checksum").expect("checksum"),
                    row.try_get("", "applied_at").expect("applied_at"),
                )
            })
            .collect()
    }

    async fn relation_present(conn: &impl ConnectionTrait, name: &str) -> bool {
        conn.query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT to_regclass($1) IS NOT NULL AS present",
            [name.into()],
        ))
        .await
        .expect("to_regclass impossible")
        .expect("ligne to_regclass attendue")
        .try_get::<bool>("", "present")
        .expect("booléen attendu")
    }

    async fn index_definition(conn: &impl ConnectionTrait, name: &str) -> Option<String> {
        conn.query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT indexdef FROM pg_indexes WHERE schemaname = current_schema() AND indexname = $1",
            [name.into()],
        ))
        .await
        .expect("lecture de pg_indexes impossible")
        .map(|row| row.try_get::<String>("", "indexdef").expect("indexdef attendu"))
    }

    async fn scalar_i64(conn: &impl ConnectionTrait, sql: &str) -> i64 {
        conn.query_one_raw(Statement::from_string(DbBackend::Postgres, sql.to_string()))
            .await
            .expect("requête scalaire impossible")
            .expect("une ligne attendue")
            .try_get::<i64>("", "value")
            .expect("colonne value bigint attendue")
    }

    #[tokio::test]
    async fn fresh_database_applies_migrations_and_is_idempotent() {
        let Some(database) = TestDatabase::create().await else {
            return;
        };
        assert!(!relation_present(&database.connection, "users").await);
        assert!(!relation_present(&database.connection, "schema_migrations").await);

        database
            .run_migrations()
            .await
            .expect("migrations initiales");

        let rows = migration_rows(&database.connection).await;
        assert_eq!(rows.len(), MIGRATIONS.len());
        assert_eq!(rows[0].0, "0001");
        assert_eq!(rows[0].1, "0001_baseline.sql");
        assert_eq!(rows[0].2, sha256_hex(MIGRATIONS[0].sql));
        assert!(rows[0].3 > 0);
        assert_eq!(rows[1].0, "0002");
        assert_eq!(rows[1].1, "0002_integrity_and_indexes.sql");
        assert_eq!(rows[1].2, sha256_hex(MIGRATIONS[1].sql));
        assert!(rows[1].3 > 0);
        assert_eq!(rows[2].0, "0003");
        assert_eq!(rows[2].1, "0003_game_history_visibility.sql");
        assert_eq!(rows[2].2, sha256_hex(MIGRATIONS[2].sql));
        assert!(rows[2].3 > 0);
        assert_eq!(rows[3].0, "0004");
        assert_eq!(rows[3].1, "0004_activity_logs_visibility_kind.sql");
        assert_eq!(rows[3].2, sha256_hex(MIGRATIONS[3].sql));
        assert!(rows[3].3 > 0);

        verify_baseline_schema(&database.connection)
            .await
            .expect("schéma migré conforme à la baseline");

        let lower_idx = index_definition(&database.connection, "users_email_lower_unique_idx")
            .await
            .expect("index unique lower(email) présent");
        assert!(lower_idx.contains("UNIQUE INDEX") && lower_idx.contains("lower(email)"));

        let moderation_users_idx =
            index_definition(&database.connection, "users_member_since_username_idx")
                .await
                .expect("index modération users présent");
        assert!(
            moderation_users_idx.contains("(member_since DESC, username ASC)")
                || moderation_users_idx.contains("(member_since DESC, username)")
        );

        let games_order_idx = index_definition(&database.connection, "games_played_at_id_idx")
            .await
            .expect("index ordre games présent");
        assert!(games_order_idx.contains("(played_at DESC, id DESC)"));

        // Index préexistants de la baseline 0001 conservés.
        assert!(relation_present(&database.connection, "games_played_at_idx").await);
        assert!(relation_present(&database.connection, "sessions_expires_at_idx").await);

        // Vérifie fonctionnellement le déclencheur best_elo et les colonnes générées.
        let user_id = Uuid::now_v7();
        database
            .connection
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "INSERT INTO users (id, email, username, member_since, elo, games_played, games_won) \
                 VALUES ($1, $2, $3, 100, 500, 4, 3)",
                [
                    user_id.into(),
                    "generated@example.com".into(),
                    "generated-check".into(),
                ],
            ))
            .await
            .expect("insertion utilisateur impossible");
        let model = user::Entity::find_by_id(user_id)
            .one(&database.connection)
            .await
            .expect("lecture utilisateur impossible")
            .expect("utilisateur présent");
        assert_eq!(model.best_elo, 500);
        assert!(model.show_game_history);
        assert_eq!(model.games_lost(), 1);
        assert!((model.win_ratio() - 75.0).abs() < 0.001);

        // Vérifie les valeurs réellement calculées par PostgreSQL (colonnes générées).
        let generated = database
            .connection
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT games_lost, win_ratio FROM users WHERE id = $1",
                [user_id.into()],
            ))
            .await
            .expect("lecture des colonnes générées impossible")
            .expect("utilisateur présent");
        let games_lost: i64 = generated
            .try_get("", "games_lost")
            .expect("games_lost bigint attendu");
        let win_ratio: f64 = generated
            .try_get("", "win_ratio")
            .expect("win_ratio double attendu");
        assert_eq!(games_lost, 1);
        assert!((win_ratio - 75.0).abs() < 0.001);

        // Second passage : aucune migration rejouée, horodatages inchangés.
        database
            .run_migrations()
            .await
            .expect("second passage idempotent");
        assert_eq!(migration_rows(&database.connection).await, rows);

        database.cleanup().await;
    }

    #[tokio::test]
    async fn existing_pre_phase2_database_converges_without_ddl_replay() {
        let Some(database) = TestDatabase::create().await else {
            return;
        };
        database
            .connection
            .execute_unprepared(MIGRATIONS[0].sql)
            .await
            .expect("création du schéma historique 0001 impossible");
        database
            .connection
            .execute_unprepared("ALTER TABLE user_creds DROP COLUMN must_change_password")
            .await
            .expect("simulation pré-phase 2 impossible");

        let user_id = Uuid::now_v7();
        let cred_id = Uuid::now_v7();
        let session_id = Uuid::now_v7();
        let game_id = Uuid::now_v7();
        let conn = &database.connection;
        for (sql, values) in [
            (
                "INSERT INTO users (id, email, username, member_since, elo) VALUES ($1, $2, $3, 1700000000, 450)",
                vec![
                    user_id.into(),
                    "Legacy.Mixed@Example.COM".into(),
                    "legacy-mixed-user".into(),
                ],
            ),
            (
                "INSERT INTO user_creds (id, user_id, password_hash) VALUES ($1, $2, '$argon2id$legacy-hash')",
                vec![cred_id.into(), user_id.into()],
            ),
            (
                "INSERT INTO sessions (id, user_id, expires_at) VALUES ($1, $2, 1900000000)",
                vec![session_id.into(), user_id.into()],
            ),
            (
                "INSERT INTO games (id, won_score, lost_score, recorded_by, played_at) VALUES ($1, 13, 8, $2, 1700000100)",
                vec![game_id.into(), user_id.into()],
            ),
            (
                "INSERT INTO game_players (game_id, user_id, elo_change, won) VALUES ($1, $2, 12, TRUE)",
                vec![game_id.into(), user_id.into()],
            ),
        ] {
            conn.execute_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                sql,
                values,
            ))
            .await
            .expect("insertion historique impossible");
        }

        database
            .run_migrations()
            .await
            .expect("convergence D1 attendue");

        let rows = migration_rows(conn).await;
        assert_eq!(
            rows.len(),
            MIGRATIONS.len(),
            "0001 marqué puis 0002+ appliqué"
        );
        assert_eq!(rows[0].0, "0001");
        assert_eq!(rows[0].2, sha256_hex(MIGRATIONS[0].sql));
        assert_eq!(rows[1].0, "0002");

        let row = conn
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                r#"
                SELECT u.id, u.email, u.member_since, u.elo, u.best_elo,
                       c.id AS cred_id, c.user_id AS cred_user_id, c.must_change_password,
                       (SELECT COUNT(*) FROM sessions s WHERE s.user_id = u.id) AS session_count,
                       (SELECT COUNT(*) FROM game_players gp WHERE gp.user_id = u.id) AS gp_count
                FROM users u
                JOIN user_creds c ON c.user_id = u.id
                WHERE u.id = $1
                "#,
                [user_id.into()],
            ))
            .await
            .expect("lecture convergence impossible")
            .expect("utilisateur historique conservé");

        assert_eq!(row.try_get::<Uuid>("", "id").unwrap(), user_id);
        assert_eq!(
            row.try_get::<String>("", "email").unwrap(),
            "legacy.mixed@example.com"
        );
        assert_eq!(
            row.try_get::<i64>("", "member_since").unwrap(),
            1_700_000_000
        );
        assert_eq!(row.try_get::<i64>("", "elo").unwrap(), 450);
        assert_eq!(row.try_get::<i64>("", "best_elo").unwrap(), 450);
        assert_eq!(row.try_get::<Uuid>("", "cred_id").unwrap(), cred_id);
        assert_eq!(row.try_get::<Uuid>("", "cred_user_id").unwrap(), user_id);
        assert!(!row.try_get::<bool>("", "must_change_password").unwrap());
        assert_eq!(row.try_get::<i64>("", "session_count").unwrap(), 1);
        assert_eq!(row.try_get::<i64>("", "gp_count").unwrap(), 1);

        verify_baseline_schema(conn)
            .await
            .expect("baseline vérifiée après convergence");

        database.cleanup().await;
    }

    #[tokio::test]
    async fn existing_post_phase2_database_preserves_flag_and_marks_baseline() {
        let Some(database) = TestDatabase::create().await else {
            return;
        };
        database
            .connection
            .execute_unprepared(MIGRATIONS[0].sql)
            .await
            .expect("création du schéma post-phase 2 impossible");

        let user_id = Uuid::now_v7();
        database
            .connection
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "INSERT INTO users (id, email, username, member_since) VALUES ($1, 'Post.Phase2@Example.org', 'post-p2-user', 42)",
                [user_id.into()],
            ))
            .await
            .expect("insertion user impossible");
        database
            .connection
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "INSERT INTO user_creds (id, user_id, password_hash, must_change_password) \
                 VALUES ($1, $2, '$argon2id$temp-hash', TRUE)",
                [Uuid::now_v7().into(), user_id.into()],
            ))
            .await
            .expect("insertion cred impossible");

        database
            .run_migrations()
            .await
            .expect("baseline post-phase 2");

        let rows = migration_rows(&database.connection).await;
        assert_eq!(
            rows.iter().map(|row| row.0.as_str()).collect::<Vec<_>>(),
            vec!["0001", "0002", "0003", "0004"]
        );

        let model = user::Entity::find_by_id(user_id)
            .one(&database.connection)
            .await
            .expect("lecture user")
            .expect("user présent");
        assert_eq!(model.email, "post.phase2@example.org");
        assert_eq!(model.member_since, 42);
        assert!(model.show_game_history);

        let flag = database
            .connection
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT must_change_password FROM user_creds WHERE user_id = $1",
                [user_id.into()],
            ))
            .await
            .expect("lecture flag")
            .expect("cred présente")
            .try_get::<bool>("", "must_change_password")
            .expect("booléen attendu");
        assert!(
            flag,
            "un drapeau must_change_password=TRUE doit être préservé"
        );

        database.cleanup().await;
    }

    #[tokio::test]
    async fn failed_baseline_verification_aborts_without_marking_or_wiping() {
        // Cas A : table `users` conflictuelle (id INTEGER uniquement, pas de user_creds).
        let Some(database) = TestDatabase::create().await else {
            return;
        };
        database
            .connection
            .execute_unprepared("CREATE TABLE users (id INTEGER PRIMARY KEY)")
            .await
            .expect("création schéma conflictuel");

        let error = database
            .run_migrations()
            .await
            .expect_err("baseline doit échouer");
        assert!(
            error.contains("0001") || error.contains("baseline"),
            "erreur : {error}"
        );
        assert!(!relation_present(&database.connection, "schema_migrations").await);
        assert!(relation_present(&database.connection, "users").await);

        // Le verrou de session a été relâché à la fermeture de la connexion dédiée :
        // un second passage échoue aussi, sans rester bloqué sur pg_advisory_lock.
        // Délai large : d'autres tests de migration parallèles sur la même base
        // partagent la clé de verrou consultatif et peuvent le détenir un moment.
        tokio::time::timeout(Duration::from_secs(30), database.run_migrations())
            .await
            .expect("le verrou consultatif ne doit pas rester bloqué après échec")
            .expect_err("échoue toujours");
        database.cleanup().await;

        // Cas B : schéma 0001 présent mais déclencheur users_sync_best_elo supprimé.
        let Some(database) = TestDatabase::create().await else {
            return;
        };
        database
            .connection
            .execute_unprepared(MIGRATIONS[0].sql)
            .await
            .expect("création 0001");
        database
            .connection
            .execute_unprepared("DROP TRIGGER users_sync_best_elo ON users")
            .await
            .expect("suppression du trigger de test");

        let error = database
            .run_migrations()
            .await
            .expect_err("trigger manquant refusé");
        assert!(error.contains("users_sync_best_elo"), "erreur : {error}");
        assert!(!relation_present(&database.connection, "schema_migrations").await);
        assert!(relation_present(&database.connection, "users").await);
        assert!(relation_present(&database.connection, "user_creds").await);

        database.cleanup().await;
    }

    #[tokio::test]
    async fn divergent_legacy_schema_is_rejected_by_baseline_verification() {
        // Cas A : expression de colonne générée divergente.
        let Some(database) = TestDatabase::create().await else {
            return;
        };
        let conn = &database.connection;
        conn.execute_unprepared(MIGRATIONS[0].sql)
            .await
            .expect("création 0001");
        for sql in [
            "DROP INDEX users_win_ratio_idx",
            "ALTER TABLE users DROP COLUMN win_ratio",
            "ALTER TABLE users ADD COLUMN win_ratio DOUBLE PRECISION GENERATED ALWAYS AS (games_won::double precision) STORED",
            "CREATE INDEX users_win_ratio_idx ON users (win_ratio DESC, elo DESC)",
        ] {
            conn.execute_unprepared(sql)
                .await
                .expect("divergence de colonne générée");
        }
        let error = database
            .run_migrations()
            .await
            .expect_err("expression générée divergente refusée");
        assert!(
            error.contains("win_ratio") && error.contains("générée"),
            "erreur : {error}"
        );
        assert!(!relation_present(conn, "schema_migrations").await);
        database.cleanup().await;

        // Cas B : action ON DELETE divergente sur une clé étrangère.
        let Some(database) = TestDatabase::create().await else {
            return;
        };
        let conn = &database.connection;
        conn.execute_unprepared(MIGRATIONS[0].sql)
            .await
            .expect("création 0001");
        conn.execute_unprepared(
            "ALTER TABLE game_players DROP CONSTRAINT game_players_game_id_fkey",
        )
        .await
        .expect("suppression FK");
        conn.execute_unprepared(
            "ALTER TABLE game_players ADD CONSTRAINT game_players_game_id_fkey FOREIGN KEY (game_id) REFERENCES games (id)",
        )
        .await
        .expect("recréation FK sans CASCADE");
        let error = database
            .run_migrations()
            .await
            .expect_err("action FK divergente refusée");
        assert!(
            error.contains("game_players_game_id_fkey"),
            "erreur : {error}"
        );
        assert!(!relation_present(conn, "schema_migrations").await);
        database.cleanup().await;

        // Cas C : déclencheur actif uniquement en mode replica (tgenabled='R').
        let Some(database) = TestDatabase::create().await else {
            return;
        };
        let conn = &database.connection;
        conn.execute_unprepared(MIGRATIONS[0].sql)
            .await
            .expect("création 0001");
        conn.execute_unprepared("ALTER TABLE users ENABLE REPLICA TRIGGER users_sync_best_elo")
            .await
            .expect("trigger replica-only");
        let error = database
            .run_migrations()
            .await
            .expect_err("trigger replica-only refusé");
        assert!(error.contains("users_sync_best_elo"), "erreur : {error}");
        assert!(!relation_present(conn, "schema_migrations").await);
        database.cleanup().await;
    }

    #[tokio::test]
    async fn duplicate_email_guard_rolls_back_0002_only_and_preserves_both_accounts() {
        let Some(database) = TestDatabase::create().await else {
            return;
        };
        database
            .connection
            .execute_unprepared(MIGRATIONS[0].sql)
            .await
            .expect("création 0001");

        let first_id = Uuid::now_v7();
        let second_id = Uuid::now_v7();
        let conn = &database.connection;
        conn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO users (id, email, username, member_since) VALUES ($1, 'Doublon@Example.com', 'doublon-un', 1)",
            [first_id.into()],
        ))
        .await
        .expect("premier utilisateur");
        conn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO users (id, email, username, member_since) VALUES ($1, 'doublon@example.com', 'doublon-deux', 2)",
            [second_id.into()],
        ))
        .await
        .expect("second utilisateur");

        let error = database
            .run_migrations()
            .await
            .expect_err("garde anti-doublon D6 attendue");
        assert!(error.contains("0002"), "version 0002 attendue : {error}");
        assert!(error.contains("D6"), "cause D6 attendue : {error}");
        assert!(!error.contains("Doublon@Example.com") && !error.contains("doublon@example.com"));

        // 0001 a été marquée dans sa transaction, 0002 a été intégralement annulée.
        let rows = migration_rows(conn).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, "0001");
        assert!(!relation_present(conn, "users_email_lower_unique_idx").await);

        let mut stored_emails = Vec::new();
        for (id, expected_email) in [
            (first_id, "Doublon@Example.com"),
            (second_id, "doublon@example.com"),
        ] {
            let email = user::Entity::find()
                .select_only()
                .column(user::Column::Email)
                .filter(user::Column::Id.eq(id))
                .into_tuple::<String>()
                .one(conn)
                .await
                .expect("lecture user")
                .expect("aucun compte supprimé");
            stored_emails.push(email.clone());
            assert_eq!(
                email, expected_email,
                "aucune fusion ni modification partielle"
            );
        }
        assert_eq!(
            scalar_i64(conn, "SELECT COUNT(*) AS value FROM users").await,
            2
        );
        assert_eq!(stored_emails.len(), 2);

        // Après correction manuelle par l'opérateur, un redémarrage reprend 0002 et réussit.
        conn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE users SET email = 'resolu@example.com' WHERE id = $1",
            [first_id.into()],
        ))
        .await
        .expect("correction manuelle");
        database
            .run_migrations()
            .await
            .expect("reprise de 0002 après correction");
        assert_eq!(migration_rows(conn).await.len(), MIGRATIONS.len());
        assert!(relation_present(conn, "users_email_lower_unique_idx").await);

        database.cleanup().await;
    }

    #[tokio::test]
    async fn checksum_drift_and_unknown_version_abort_on_restart() {
        let Some(database) = TestDatabase::create_migrated().await else {
            return;
        };
        let conn = &database.connection;

        conn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE schema_migrations SET checksum = $1 WHERE version = '0002'",
            ["0".repeat(64).into()],
        ))
        .await
        .expect("modification du checksum de test");
        let error = database
            .run_migrations()
            .await
            .expect_err("drift checksum doit échouer");
        assert!(
            error.contains("0002") && error.contains("SHA-256"),
            "erreur : {error}"
        );

        conn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE schema_migrations SET checksum = $1 WHERE version = '0002'",
            [sha256_hex(MIGRATIONS[1].sql).into()],
        ))
        .await
        .expect("restauration du checksum");
        database
            .run_migrations()
            .await
            .expect("checksum restauré valide");

        conn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO schema_migrations (version, name, checksum, applied_at) VALUES ('9999', '9999_future.sql', $1, 1)",
            [sha256_hex("x").into()],
        ))
        .await
        .expect("insertion version inconnue");
        let error = database
            .run_migrations()
            .await
            .expect_err("version inconnue refusée");
        assert!(error.contains("9999"), "erreur : {error}");

        database.cleanup().await;
    }

    async fn lock_session(url: &str) -> DatabaseConnection {
        let mut options = ConnectOptions::new(url.to_string());
        options
            .max_connections(1)
            .min_connections(1)
            .connect_timeout(Duration::from_secs(5))
            .acquire_timeout(Duration::from_secs(5))
            .sqlx_logging(false);
        let conn = Database::connect(options)
            .await
            .expect("connexion de verrou impossible");
        conn.query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT pg_advisory_lock($1)",
            [MIGRATION_LOCK_KEY.into()],
        ))
        .await
        .expect("verrou manuel impossible");
        conn
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_migration_attempts_are_serialized_by_advisory_lock() {
        // 1. Deux runners lancés simultanément sur la même base vierge réussissent tous les deux.
        let Some(database) = TestDatabase::create().await else {
            return;
        };
        let url = database.database_url().to_string();
        let schema = database.schema_name().to_string();
        let pool = PoolConfig::default();
        let (first, second) = tokio::join!(
            super::run(&url, &pool, Some(&schema)),
            super::run(&url, &pool, Some(&schema)),
        );
        first.expect("premier runner concurrent");
        second.expect("second runner concurrent");
        assert_eq!(
            migration_rows(&database.connection).await.len(),
            MIGRATIONS.len()
        );
        verify_baseline_schema(&database.connection)
            .await
            .expect("schéma complet après course");

        // 2. Un verrou consultatif détenu par une autre session bloque le runner jusqu'au unlock.
        let Some(lock_target) = TestDatabase::create().await else {
            database.cleanup().await;
            return;
        };
        let manual_conn = lock_session(lock_target.database_url()).await;

        let target_url = lock_target.database_url().to_string();
        let target_schema = lock_target.schema_name().to_string();
        let runner_task = tokio::spawn(async move {
            super::run(&target_url, &PoolConfig::default(), Some(&target_schema)).await
        });

        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            !runner_task.is_finished(),
            "le runner doit attendre la libération du verrou consultatif"
        );

        manual_conn
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT pg_advisory_unlock($1)",
                [MIGRATION_LOCK_KEY.into()],
            ))
            .await
            .expect("libération du verrou manuel");
        let _ = manual_conn.close().await;

        tokio::time::timeout(Duration::from_secs(20), runner_task)
            .await
            .expect("le runner doit reprendre après libération du verrou")
            .expect("tâche runner")
            .expect("migration après déverrouillage");

        assert_eq!(
            migration_rows(&lock_target.connection).await.len(),
            MIGRATIONS.len(),
            "migrations appliquées une seule fois dans le schéma cible"
        );

        database.cleanup().await;
        lock_target.cleanup().await;
    }

    fn unique_constraint_name(error: &DbErr) -> Option<String> {
        if let DbErr::Query(sea_orm::RuntimeErr::SqlxError(sqlx_error))
        | DbErr::Exec(sea_orm::RuntimeErr::SqlxError(sqlx_error)) = error
        {
            if let sea_orm::sqlx::Error::Database(database_error) = sqlx_error.deref() {
                return database_error.constraint().map(str::to_string);
            }
        }
        None
    }

    #[tokio::test]
    async fn lower_email_unique_index_rejects_case_variants_and_lookup_normalizes() {
        let Some(database) = TestDatabase::create_migrated().await else {
            return;
        };
        let conn = &database.connection;
        let user_id = Uuid::now_v7();

        conn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO users (id, email, username, member_since) VALUES ($1, 'canonical@example.com', 'canonical-user', 42)",
            [user_id.into()],
        ))
        .await
        .expect("insertion utilisateur canonique");

        // Insertion SQL directe en casse différente : users_email_unique (exact) ne
        // la voit pas, mais l'index unique lower(email) doit la rejeter.
        let duplicate_error = conn
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "INSERT INTO users (id, email, username, member_since) VALUES ($1, 'Canonical@Example.com', 'variant-user', 43)",
                [Uuid::now_v7().into()],
            ))
            .await
            .expect_err("doublon insensible à la casse refusé");
        assert!(matches!(
            duplicate_error.sql_err(),
            Some(SqlErr::UniqueConstraintViolation(_))
        ));
        assert_eq!(
            unique_constraint_name(&duplicate_error).as_deref(),
            Some("users_email_lower_unique_idx")
        );

        assert_eq!(
            scalar_i64(conn, "SELECT COUNT(*) AS value FROM users").await,
            1
        );

        // Lookup applicatif index-friendly `email = normalized` sur entrée non normalisée.
        for input in [
            "canonical@example.com",
            "  CANONICAL@EXAMPLE.COM  ",
            "\tCanonical@Example.Com",
        ] {
            let found = crate::server::db::get_user_by_email_with_conn(conn, input)
                .await
                .expect("lecture par email")
                .expect("utilisateur trouvé");
            assert_eq!(found.id, user_id);
        }

        database.cleanup().await;
    }

    #[tokio::test]
    async fn hot_query_indexes_are_usable_in_explain_plans() {
        let Some(database) = TestDatabase::create_migrated().await else {
            return;
        };
        let txn = database
            .connection
            .begin()
            .await
            .expect("transaction EXPLAIN");
        txn.execute_unprepared("SET LOCAL enable_seqscan = off")
            .await
            .expect("SET LOCAL enable_seqscan");

        let explain = |sql: &'static str| {
            let txn = &txn;
            async move {
                let rows = txn
                    .query_all_raw(Statement::from_string(DbBackend::Postgres, sql))
                    .await
                    .expect("EXPLAIN impossible");
                rows.into_iter()
                    .map(|row| row.try_get::<String>("", "QUERY PLAN").expect("QUERY PLAN"))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        };

        let users_plan = explain(
            "EXPLAIN (COSTS OFF) SELECT id, username, member_since FROM users ORDER BY member_since DESC, username ASC LIMIT 8",
        )
        .await;
        assert!(
            users_plan.contains("users_member_since_username_idx"),
            "plan modération users : {users_plan}"
        );

        let games_plan = explain(
            "EXPLAIN (COSTS OFF) SELECT id, played_at FROM games ORDER BY played_at DESC, id DESC LIMIT 5",
        )
        .await;
        assert!(
            games_plan.contains("games_played_at_id_idx"),
            "plan ordre games : {games_plan}"
        );

        let email_plan =
            explain("EXPLAIN (COSTS OFF) SELECT id FROM users WHERE email = 'lookup@example.com'")
                .await;
        assert!(
            email_plan.contains("users_email_unique"),
            "plan lookup email : {email_plan}"
        );

        txn.rollback().await.expect("rollback EXPLAIN");
        database.cleanup().await;
    }
}
