//! Aides pour les tests serveur nécessitant PostgreSQL.
//!
//! Les tests de base de données sont activés par `TEST_DATABASE_URL` et
//! ignorés proprement en local lorsqu'elle est absente. Dans le job CI dédié,
//! `REQUIRE_DB_TESTS=1` transforme l'absence de `TEST_DATABASE_URL` en échec
//! explicite afin qu'aucun test de base de données ne soit sauté silencieusement.

use std::time::Duration;

use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseConnection};
use uuid::Uuid;

fn connect_options(url: String, schema: Option<&str>) -> ConnectOptions {
    let mut options = ConnectOptions::new(url);
    options
        .max_connections(2)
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
/// touche jamais la `OnceCell` globale `DB`. Avant la phase 3a (migrations),
/// l'isolation passe par ce schéma SQL et non par le runner de migrations.
pub struct TestDatabase {
    pub connection: DatabaseConnection,
    base_url: String,
    schema: String,
    cleaned_up: bool,
}

async fn drop_schema(base_url: String, schema: String) {
    if let Ok(admin) = Database::connect(connect_options(base_url, None)).await {
        let _ = admin
            .execute_unprepared(&format!(r#"DROP SCHEMA IF EXISTS "{schema}" CASCADE"#))
            .await;
        let _ = admin.close().await;
    }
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
                    drop_schema(base_url, schema).await;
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

    /// Supprime le schéma isolé et ferme la connexion de test.
    pub async fn cleanup(mut self) {
        let _ = self.connection.close_by_ref().await;
        drop_schema(self.base_url.clone(), self.schema.clone()).await;
        self.cleaned_up = true;
    }
}

impl Drop for TestDatabase {
    fn drop(&mut self) {
        if self.cleaned_up {
            return;
        }

        let base_url = self.base_url.clone();
        let schema = self.schema.clone();
        let _ = std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            runtime.block_on(drop_schema(base_url, schema));
        })
        .join();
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
