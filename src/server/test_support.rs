//! Aides pour les tests serveur nécessitant PostgreSQL.
//!
//! Les tests de base de données sont activés par `TEST_DATABASE_URL` et
//! ignorés proprement en local lorsqu'elle est absente. Dans le job CI dédié,
//! `REQUIRE_DB_TESTS=1` transforme l'absence de `TEST_DATABASE_URL` en échec
//! explicite afin qu'aucun test de base de données ne soit sauté silencieusement.

use std::time::Duration;

use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseConnection};
use uuid::Uuid;

use crate::server::{config::PoolConfig, migrations};

fn connect_options(url: String, schema: Option<&str>) -> ConnectOptions {
    let mut options = ConnectOptions::new(url);
    // 4 connexions : les tests de concurrence tiennent un verrou témoin tout
    // en laissant deux opérations concurrentes s'exécuter.
    options
        .max_connections(4)
        .min_connections(1)
        .connect_timeout(Duration::from_secs(10))
        .sqlx_logging(false);
    if let Some(schema) = schema {
        options.set_schema_search_path(schema);
    }
    options
}

/// Retourne l'URL de la base de test, ou `None` si les tests DB sont ignorés.
///
/// En CI, `REQUIRE_DB_TESTS` doit toujours être accompagné de
/// `TEST_DATABASE_URL` : une configuration incomplète fait échouer le test.
pub fn test_database_url() -> Option<String> {
    match std::env::var("TEST_DATABASE_URL") {
        Ok(url) if !url.trim().is_empty() => Some(url),
        _ => {
            if std::env::var_os("REQUIRE_DB_TESTS").is_some() {
                panic!("TEST_DATABASE_URL doit être défini lorsque REQUIRE_DB_TESTS est activé");
            }
            eprintln!("TEST_DATABASE_URL absent : test PostgreSQL ignoré");
            None
        }
    }
}

/// Base PostgreSQL de test isolée dans un schéma éphémère.
///
/// Chaque test module crée ainsi son propre schéma et sa connexion ; il ne
/// touche jamais la `OnceCell` globale `DB`. `create()` fournit un schéma vide
/// (utile pour simuler un schéma historique avant migration) et `create_migrated()`
/// provisionne le schéma via le runner D1 de production (`0001` puis `0002+`).
pub struct TestDatabase {
    pub connection: DatabaseConnection,
    base_url: String,
    schema: String,
    cleaned_up: bool,
}

async fn drop_schema(base_url: String, schema: String) -> Result<(), String> {
    let admin = Database::connect(connect_options(base_url, None))
        .await
        .map_err(|error| format!("connexion administrateur impossible : {error}"))?;
    let result = admin
        .execute_unprepared(&format!(r#"DROP SCHEMA IF EXISTS "{schema}" CASCADE"#))
        .await
        .map_err(|error| format!("DROP SCHEMA impossible : {error}"));
    let _ = admin.close().await;
    result.map(|_| ())
}

impl TestDatabase {
    /// Crée un schéma isolé et une connexion dont le `search_path` pointe dessus.
    pub async fn create() -> Option<Self> {
        let base_url = test_database_url()?;
        let schema = format!("leaderboule_test_{}", Uuid::now_v7().simple());

        let admin = Database::connect(connect_options(base_url.clone(), None))
            .await
            .expect("connexion PostgreSQL de test impossible");
        admin
            .execute_unprepared(&format!(r#"CREATE SCHEMA "{schema}""#))
            .await
            .expect("création du schéma de test impossible");
        let _ = admin.close().await;

        let connection =
            match Database::connect(connect_options(base_url.clone(), Some(&schema))).await {
                Ok(connection) => connection,
                Err(error) => {
                    if let Err(cleanup_error) = drop_schema(base_url, schema).await {
                        eprintln!("Nettoyage du schéma de test échoué : {cleanup_error}");
                    }
                    panic!("connexion PostgreSQL au schéma de test impossible: {error}");
                }
            };

        println!("DB_TEST_EXECUTED: schema={schema}");

        Some(Self {
            connection,
            base_url,
            schema,
            cleaned_up: false,
        })
    }

    /// Crée un schéma isolé et applique toutes les migrations D1 du binaire dessus.
    pub async fn create_migrated() -> Option<Self> {
        let database = Self::create().await?;
        database
            .run_migrations()
            .await
            .expect("application initiale des migrations D1 impossible");
        Some(database)
    }

    /// URL de la base PostgreSQL de base (connexion admin du harness).
    pub fn database_url(&self) -> &str {
        &self.base_url
    }

    /// Nom du schéma isolé (pour passer au runner D1 ou à un second pool).
    pub fn schema_name(&self) -> &str {
        &self.schema
    }

    /// Exécute le runner D1 sur le schéma isolé de ce `TestDatabase`.
    ///
    /// Le runner ouvre sa propre connexion dédiée (`max_connections(1)`) avec
    /// `search_path` pointant sur ce schéma : la base publique et la `OnceCell`
    /// globale `DB` ne sont jamais touchées.
    pub async fn run_migrations(&self) -> Result<(), String> {
        migrations::run(&self.base_url, &PoolConfig::default(), Some(&self.schema))
            .await
            .map_err(|error| error.to_string())
    }

    /// Supprime le schéma isolé et ferme la connexion de test.
    pub async fn cleanup(mut self) {
        let _ = self.connection.close_by_ref().await;
        match drop_schema(self.base_url.clone(), self.schema.clone()).await {
            Ok(()) => self.cleaned_up = true,
            Err(error) => {
                eprintln!(
                    "Nettoyage du schéma de test {} échoué : {error}",
                    self.schema
                );
            }
        }
    }
}

impl Drop for TestDatabase {
    fn drop(&mut self) {
        if self.cleaned_up {
            return;
        }

        let base_url = self.base_url.clone();
        let schema = self.schema.clone();
        let log_schema = schema.clone();
        let outcome = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| "runtime temporaire impossible".to_string())?;
            runtime.block_on(drop_schema(base_url, schema))
        })
        .join();
        match outcome {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                eprintln!("Nettoyage du schéma de test {log_schema} échoué : {error}");
            }
            Err(_) => eprintln!("Nettoyage du schéma de test {log_schema} interrompu"),
        }
    }
}

mod tests {
    use sea_orm::{ConnectionTrait, DbBackend, Statement};

    use super::TestDatabase;

    #[tokio::test]
    async fn db_connectivity_smoke_test() {
        let Some(database) = TestDatabase::create().await else {
            return;
        };

        let row = database
            .connection
            .query_one_raw(Statement::from_string(
                DbBackend::Postgres,
                "SELECT 1 AS connectivity",
            ))
            .await
            .expect("la requête SELECT 1 de test doit réussir")
            .expect("SELECT 1 doit retourner une ligne");
        let connectivity: i32 = row
            .try_get("", "connectivity")
            .expect("SELECT 1 doit retourner un entier");

        assert_eq!(connectivity, 1);
        database.cleanup().await;
    }
}
