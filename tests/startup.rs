#![cfg(all(feature = "server", not(target_arch = "wasm32")))]

use std::{
    path::{Path, PathBuf},
    process::{Output, Stdio},
    time::Duration,
};

use argon2::{Argon2, PasswordHasher};
use sea_orm::{ConnectOptions, ConnectionTrait, Database, DbBackend, Statement};
use tokio::process::Command;
use uuid::Uuid;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(20);

fn test_database_url() -> Option<String> {
    match std::env::var("TEST_DATABASE_URL") {
        Ok(url) if !url.trim().is_empty() => Some(url),
        _ => {
            if std::env::var_os("REQUIRE_DB_TESTS").is_some() {
                panic!("TEST_DATABASE_URL doit être défini lorsque REQUIRE_DB_TESTS est activé");
            }
            eprintln!("TEST_DATABASE_URL absent : test de démarrage PostgreSQL ignoré");
            None
        }
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("leaderboule-startup-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).expect("création du dossier temporaire impossible");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn stage_public_assets(&self) {
        let public = self.0.join("public");
        std::fs::create_dir_all(&public).expect("création du dossier public temporaire impossible");
        for name in ["landing.html", "style.css", "theme-init.js"] {
            std::fs::copy(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("public")
                    .join(name),
                public.join(name),
            )
            .expect("copie d'un asset public impossible");
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn free_loopback_port() -> u16 {
    let listener =
        std::net::TcpListener::bind(("127.0.0.1", 0)).expect("port loopback libre introuvable");
    listener
        .local_addr()
        .expect("adresse locale du port libre introuvable")
        .port()
}

fn two_loopback_ports() -> (u16, u16) {
    let first =
        std::net::TcpListener::bind(("127.0.0.1", 0)).expect("premier port loopback introuvable");
    let second =
        std::net::TcpListener::bind(("127.0.0.1", 0)).expect("second port loopback introuvable");
    let first_port = first
        .local_addr()
        .expect("adresse locale du premier port introuvable")
        .port();
    let second_port = second
        .local_addr()
        .expect("adresse locale du second port introuvable")
        .port();
    (first_port, second_port)
}

fn server_command(cwd: &Path, port: u16) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_leaderboule"));
    command
        .current_dir(cwd)
        .env("IP", "127.0.0.1")
        .env("PORT", port.to_string())
        .env("RUST_LOG", "info")
        .env("PUBLIC_ORIGIN", format!("http://127.0.0.1:{port}"))
        .env_remove("DATABASE_URL")
        .env_remove("APP_PORT")
        .env_remove("ADMIN_EMAILS")
        .env_remove("HELLOASSO_CLIENT_ID")
        .env_remove("HELLOASSO_CLIENT_SECRET")
        .env_remove("HELLOASSO_SLUG")
        .env_remove("HELLOASSO_FORM_SLUG")
        .env_remove("DB_MAX_CONNECTIONS")
        .env_remove("DB_MIN_CONNECTIONS")
        .env_remove("DB_CONNECT_TIMEOUT_SECS")
        .env_remove("DB_ACQUIRE_TIMEOUT_SECS")
        .env_remove("DB_IDLE_TIMEOUT_SECS")
        .env_remove("DB_MAX_LIFETIME_SECS")
        .env_remove("DB_STATEMENT_TIMEOUT_SECS")
        .env_remove("DIOXUS_PUBLIC_PATH")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

async fn wait_for_output(mut command: Command, timeout: Duration) -> Output {
    let child = command.spawn().expect("lancement du binaire impossible");
    tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .expect("le serveur aurait dû s'arrêter avant le délai")
        .expect("attente de la sortie du serveur impossible")
}

fn combined_output(output: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn assert_clean_failure(output: &Output, expected_hint: &str) {
    let text = combined_output(output);
    assert_eq!(
        output.status.code(),
        Some(1),
        "code de sortie inattendu : {text}"
    );
    assert!(
        !text.contains("panicked at"),
        "le serveur ne doit pas paniquer : {text}"
    );
    assert!(
        text.contains(expected_hint),
        "message d'erreur attendu ({expected_hint}) : {text}"
    );
}

fn assert_security_headers(response: &reqwest::Response) {
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
    };
    assert_eq!(
        header("x-content-type-options"),
        Some("nosniff"),
        "en-tête X-Content-Type-Options manquant"
    );
    let csp = header("content-security-policy").unwrap_or("");
    assert!(
        csp.contains("script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'")
            && csp.contains("frame-ancestors 'none'"),
        "CSP inattendue : {csp}"
    );
    assert_eq!(
        header("referrer-policy"),
        Some("strict-origin-when-cross-origin"),
        "en-tête Referrer-Policy manquant"
    );
    assert_eq!(
        header("permissions-policy"),
        Some("geolocation=(), microphone=(), camera=()"),
        "en-tête Permissions-Policy manquant"
    );
    assert_eq!(
        header("x-frame-options"),
        Some("DENY"),
        "en-tête X-Frame-Options manquant"
    );
}

fn connect_options(url: &str) -> ConnectOptions {
    let mut options = ConnectOptions::new(url.to_string());
    options
        .max_connections(1)
        .min_connections(1)
        .connect_timeout(Duration::from_secs(10))
        .sqlx_logging(false);
    options
}

fn replace_database_name(url: &str, database: &str) -> String {
    let (base, query) = match url.split_once('?') {
        Some((base, query)) => (base, Some(query)),
        None => (url, None),
    };
    let Some((prefix, _)) = base.rsplit_once('/') else {
        panic!("TEST_DATABASE_URL doit contenir un nom de base");
    };
    match query {
        Some(query) => format!("{prefix}/{database}?{query}"),
        None => format!("{prefix}/{database}"),
    }
}

async fn drop_database(base_url: &str, name: &str) -> Result<(), &'static str> {
    let admin = Database::connect(connect_options(base_url))
        .await
        .map_err(|_| "connexion administrateur impossible")?;
    admin
        .execute_unprepared(&format!(r#"DROP DATABASE IF EXISTS "{name}" WITH (FORCE)"#))
        .await
        .map_err(|_| "suppression de la base impossible")?;
    admin
        .close()
        .await
        .map_err(|_| "fermeture de la connexion administrateur impossible")?;
    Ok(())
}

struct EphemeralDatabase {
    base_url: String,
    name: String,
    url: String,
    cleaned_up: bool,
}

impl EphemeralDatabase {
    async fn create() -> Option<Self> {
        let base_url = test_database_url()?;
        let name = format!("leaderboule_startup_{}", Uuid::new_v4().simple());

        let admin = Database::connect(connect_options(&base_url))
            .await
            .expect("connexion à la base de test impossible");
        admin
            .execute_unprepared(&format!(r#"CREATE DATABASE "{name}""#))
            .await
            .expect("création de la base de test impossible");
        let _ = admin.close().await;

        let url = replace_database_name(&base_url, &name);
        println!("DB_TEST_EXECUTED: database={name}");

        Some(Self {
            base_url,
            name,
            url,
            cleaned_up: false,
        })
    }

    async fn cleanup(mut self) -> Result<(), &'static str> {
        drop_database(&self.base_url, &self.name).await?;
        self.cleaned_up = true;
        Ok(())
    }
}

impl Drop for EphemeralDatabase {
    fn drop(&mut self) {
        if self.cleaned_up {
            return;
        }
        let base_url = self.base_url.clone();
        let name = self.name.clone();
        let log_name = name.clone();
        let outcome = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| "runtime temporaire impossible")?;
            runtime.block_on(drop_database(&base_url, &name))
        })
        .join();
        match outcome {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                eprintln!("Nettoyage de la base de test {log_name} échoué : {error}");
            }
            Err(_) => eprintln!("Nettoyage de la base de test {log_name} interrompu"),
        }
    }
}

async fn wait_until_ready(child: &mut tokio::process::Child, port: u16) -> bool {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(1))
        .build()
        .expect("client HTTP de test impossible");
    let deadline = tokio::time::Instant::now() + STARTUP_TIMEOUT;
    loop {
        if let Ok(Some(_status)) = child.try_wait() {
            return false;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        if client
            .get(format!("http://127.0.0.1:{port}/"))
            .send()
            .await
            .is_ok()
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn startup_fails_without_database_url() {
    let temp = TempDir::new();
    let port = free_loopback_port();
    let command = server_command(temp.path(), port);

    let output = wait_for_output(command, STARTUP_TIMEOUT).await;
    assert_clean_failure(&output, "DATABASE_URL");
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err(),
        "le serveur ne doit pas rester à l'écoute après un échec de démarrage"
    );
}

#[tokio::test]
async fn startup_fails_when_database_is_unreachable() {
    let temp = TempDir::new();
    let (port, database_port) = two_loopback_ports();
    let mut command = server_command(temp.path(), port);
    command.env(
        "DATABASE_URL",
        format!("postgres://leaderboule:leaderboule@127.0.0.1:{database_port}/leaderboule"),
    );

    let output = wait_for_output(command, STARTUP_TIMEOUT).await;
    assert_clean_failure(&output, "PostgreSQL");
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err(),
        "le serveur ne doit pas rester à l'écoute après un échec de démarrage"
    );
}

#[tokio::test]
async fn startup_fails_on_invalid_public_origin() {
    let temp = TempDir::new();
    let port = free_loopback_port();
    let mut command = server_command(temp.path(), port);
    command
        .env(
            "DATABASE_URL",
            "postgres://leaderboule:leaderboule@127.0.0.1:1/leaderboule",
        )
        .env("PUBLIC_ORIGIN", "ftp://invalide.example");

    let output = wait_for_output(command, STARTUP_TIMEOUT).await;
    assert_clean_failure(&output, "PUBLIC_ORIGIN");
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err(),
        "le serveur ne doit pas rester à l'écoute après un échec de démarrage"
    );
}

#[tokio::test]
async fn startup_fails_on_invalid_admin_emails() {
    let temp = TempDir::new();
    let port = free_loopback_port();
    let mut command = server_command(temp.path(), port);
    command
        .env(
            "DATABASE_URL",
            "postgres://leaderboule:leaderboule@127.0.0.1:1/leaderboule",
        )
        .env("ADMIN_EMAILS", "pas-un-email");

    let output = wait_for_output(command, STARTUP_TIMEOUT).await;
    assert_clean_failure(&output, "ADMIN_EMAILS");
    let text = combined_output(&output);
    assert!(
        !text.contains("pas-un-email"),
        "la valeur brute de ADMIN_EMAILS ne doit pas être journalisée : {text}"
    );
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err(),
        "le serveur ne doit pas rester à l'écoute après un échec de démarrage"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_initializes_database_and_serves() {
    let Some(ephemeral) = EphemeralDatabase::create().await else {
        return;
    };
    let temp = TempDir::new();
    temp.stage_public_assets();
    let port = free_loopback_port();
    let mut command = server_command(temp.path(), port);
    command.env("DATABASE_URL", &ephemeral.url).env(
        "DIOXUS_PUBLIC_PATH",
        concat!(env!("CARGO_MANIFEST_DIR"), "/public"),
    );

    let mut child = command.spawn().expect("lancement du serveur impossible");
    if !wait_until_ready(&mut child, port).await {
        let _ = child.kill().await;
        let output = child
            .wait_with_output()
            .await
            .expect("sortie du serveur impossible");
        panic!("le serveur n'a pas démarré : {}", combined_output(&output));
    }

    let db = Database::connect(connect_options(&ephemeral.url))
        .await
        .expect("connexion à la base de test impossible");
    let row = db
        .query_one_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT to_regclass('public.users') IS NOT NULL AS initialized",
        ))
        .await
        .expect("vérification du schéma impossible")
        .expect("une ligne de résultat attendue");
    let initialized: bool = row
        .try_get("", "initialized")
        .expect("booléen d'initialisation attendu");
    assert!(
        initialized,
        "le schéma doit être créé au démarrage avant de servir"
    );
    let versions = db
        .query_all_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT version FROM schema_migrations ORDER BY version ASC",
        ))
        .await
        .expect("lecture de schema_migrations impossible")
        .into_iter()
        .map(|row| row.try_get::<String>("", "version").expect("version texte"))
        .collect::<Vec<_>>();
    assert_eq!(
        versions,
        vec![
            "0001".to_string(),
            "0002".to_string(),
            "0003".to_string(),
            "0004".to_string()
        ],
        "une base neuve applique 0001, 0002, 0003 puis 0004 avant de servir"
    );
    let _ = db.close().await;

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .expect("client HTTP de test impossible");
    let response = client
        .get(format!("http://127.0.0.1:{port}/"))
        .send()
        .await
        .expect("requête HTTP vers le serveur impossible");
    assert!(
        response.status().is_success(),
        "statut HTTP inattendu : {}",
        response.status()
    );
    assert_security_headers(&response);
    let landing_body = response
        .text()
        .await
        .expect("corps de la page d'accueil illisible");
    assert!(
        landing_body.contains("Petanqu'INSA"),
        "la page d'accueil réelle doit être servie : {landing_body}"
    );
    assert!(
        !landing_body.contains("Page d'accueil indisponible"),
        "aucun fallback silencieux ne doit être servi : {landing_body}"
    );

    let health = client
        .get(format!("http://127.0.0.1:{port}/healthz"))
        .send()
        .await
        .expect("requête HTTP vers /healthz impossible");
    assert_eq!(
        health.status(),
        reqwest::StatusCode::OK,
        "/healthz doit répondre 200 après initialisation"
    );
    assert_security_headers(&health);
    let health_body = health.text().await.expect("corps de /healthz illisible");
    assert_eq!(
        health_body, "ok",
        "/healthz doit renvoyer le corps ok (pas une page SSR)"
    );

    let theme = client
        .get(format!("http://127.0.0.1:{port}/theme-init.js"))
        .send()
        .await
        .expect("requête HTTP vers /theme-init.js impossible");
    assert!(
        theme.status().is_success(),
        "theme-init.js doit être servi : {}",
        theme.status()
    );
    assert_security_headers(&theme);
    let theme_body = theme
        .text()
        .await
        .expect("corps de /theme-init.js illisible");
    assert!(
        theme_body.contains("leaderboule-theme"),
        "contenu de /theme-init.js inattendu : {theme_body}"
    );

    std::fs::remove_file(temp.path().join("public/landing.html"))
        .expect("suppression de landing.html temporaire impossible");
    let missing_landing = client
        .get(format!("http://127.0.0.1:{port}/"))
        .send()
        .await
        .expect("requête HTTP vers le serveur impossible");
    assert_eq!(
        missing_landing.status(),
        reqwest::StatusCode::SERVICE_UNAVAILABLE,
        "une landing absente ne doit pas renvoyer un fallback 200"
    );

    let response = client
        .post(format!("http://127.0.0.1:{port}{}", login_endpoint_path()))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(r#"{"email":"inconnu@example.com","password":"motdepasse-test"}"#)
        .send()
        .await
        .expect("requête HTTP vers le serveur impossible");
    assert_eq!(
        response.status(),
        reqwest::StatusCode::FORBIDDEN,
        "une requête mutante sans Origin doit être refusée avant le handler"
    );

    let response = client
        .post(format!("http://127.0.0.1:{port}{}", login_endpoint_path()))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(reqwest::header::ORIGIN, format!("http://127.0.0.1:{port}"))
        .body(r#"{"email":"inconnu@example.com","password":"motdepasse-test"}"#)
        .send()
        .await
        .expect("requête HTTP vers le serveur impossible");
    assert_eq!(
        response.status(),
        reqwest::StatusCode::SERVICE_UNAVAILABLE,
        "statut HTTP inattendu pour un email inconnu sans Helloasso"
    );
    let body = response
        .text()
        .await
        .expect("corps de réponse HTTP illisible");
    assert!(
        body.contains("Le service Helloasso est temporairement indisponible. Réessayez plus tard."),
        "message 503 attendu : {body}"
    );
    assert!(
        !body.contains("postgres") && !body.contains("DATABASE_URL") && !body.contains("panicked"),
        "détail interne inattendu dans la réponse 503 : {body}"
    );

    let _ = child.kill().await;
    let output = child
        .wait_with_output()
        .await
        .expect("sortie du serveur impossible");
    let text = combined_output(&output);
    assert!(
        !text.contains("panicked at"),
        "le serveur ne doit pas paniquer : {text}"
    );
    assert!(
        text.contains("Helloasso"),
        "avertissement de configuration Helloasso attendu : {text}"
    );

    ephemeral
        .cleanup()
        .await
        .expect("nettoyage de la base de test impossible");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_fails_when_public_assets_are_missing() {
    let Some(ephemeral) = EphemeralDatabase::create().await else {
        return;
    };
    let temp = TempDir::new();
    let port = free_loopback_port();
    let mut command = server_command(temp.path(), port);
    command.env("DATABASE_URL", &ephemeral.url).env(
        "DIOXUS_PUBLIC_PATH",
        concat!(env!("CARGO_MANIFEST_DIR"), "/public"),
    );

    let output = wait_for_output(command, STARTUP_TIMEOUT).await;
    assert_clean_failure(&output, "public/landing.html");
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err(),
        "le serveur ne doit pas rester à l'écoute quand les assets publics manquent"
    );

    ephemeral
        .cleanup()
        .await
        .expect("nettoyage de la base de test impossible");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn temporary_password_login_returns_change_required_without_session_cookie() {
    let Some(ephemeral) = EphemeralDatabase::create().await else {
        return;
    };
    let temp = TempDir::new();
    temp.stage_public_assets();
    let port = free_loopback_port();
    let mut command = server_command(temp.path(), port);
    command.env("DATABASE_URL", &ephemeral.url).env(
        "DIOXUS_PUBLIC_PATH",
        concat!(env!("CARGO_MANIFEST_DIR"), "/public"),
    );

    let mut child = command.spawn().expect("lancement du serveur impossible");
    if !wait_until_ready(&mut child, port).await {
        let _ = child.kill().await;
        let output = child
            .wait_with_output()
            .await
            .expect("sortie du serveur impossible");
        panic!("le serveur n'a pas démarré : {}", combined_output(&output));
    }

    let db = Database::connect(connect_options(&ephemeral.url))
        .await
        .expect("connexion à la base de test impossible");
    let user_id = Uuid::now_v7();
    let email = format!("temp-{}@example.com", user_id.simple());
    let temporary_password = "a".repeat(64);
    let password_hash = Argon2::default()
        .hash_password(temporary_password.as_bytes())
        .expect("hachage du mot de passe temporaire impossible")
        .to_string();
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO users (id, email, username, member_since) VALUES ($1, $2, $3, 0)",
        [
            user_id.into(),
            email.clone().into(),
            "temp-login".to_string().into(),
        ],
    ))
    .await
    .expect("insertion utilisateur temporaire impossible");
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO user_creds (id, user_id, password_hash, must_change_password) \
         VALUES ($1, $2, $3, TRUE)",
        [Uuid::now_v7().into(), user_id.into(), password_hash.into()],
    ))
    .await
    .expect("insertion identifiants temporaires impossible");

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .expect("client HTTP de test impossible");
    let body = serde_json::json!({
        "email": email,
        "password": temporary_password,
    })
    .to_string();
    let response = client
        .post(format!("http://127.0.0.1:{port}{}", login_endpoint_path()))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(reqwest::header::ORIGIN, format!("http://127.0.0.1:{port}"))
        .body(body)
        .send()
        .await
        .expect("requête HTTP vers le serveur impossible");
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert!(
        response
            .headers()
            .get(reqwest::header::SET_COOKIE)
            .is_none(),
        "une connexion avec mot de passe temporaire ne doit pas créer de cookie de session"
    );
    let body = response
        .text()
        .await
        .expect("corps de réponse HTTP illisible");
    assert!(
        body.contains("PasswordChangeRequired"),
        "résultat PasswordChangeRequired attendu : {body}"
    );

    let session_count = db
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT COUNT(*) AS session_count FROM sessions WHERE user_id = $1",
            [user_id.into()],
        ))
        .await
        .expect("comptage des sessions impossible")
        .expect("une ligne de résultat attendue");
    let session_count: i64 = session_count
        .try_get("", "session_count")
        .expect("compteur de sessions attendu");
    assert_eq!(
        session_count, 0,
        "aucune session ne doit être créée pour un mot de passe temporaire"
    );

    let _ = db.close().await;
    let _ = child.kill().await;
    let output = child
        .wait_with_output()
        .await
        .expect("sortie du serveur impossible");
    let text = combined_output(&output);
    assert!(
        !text.contains("panicked at"),
        "le serveur ne doit pas paniquer : {text}"
    );

    ephemeral
        .cleanup()
        .await
        .expect("nettoyage de la base de test impossible");
}

fn server_fn_path(module_path: &str, function_name: &str) -> String {
    let hash = dioxus::fullstack::xxhash_rust::const_xxh64::xxh64(
        format!(
            "{}:{}::{}",
            env!("CARGO_MANIFEST_DIR"),
            env!("CARGO_PKG_NAME"),
            module_path
        )
        .as_bytes(),
        0,
    );
    format!("/api/{function_name}{hash}")
}

fn login_endpoint_path() -> String {
    server_fn_path("api::auth", "login")
}

fn get_access_endpoint_path() -> String {
    server_fn_path("api::db::current_user", "get_access")
}

fn moderation_list_users_endpoint_path() -> String {
    server_fn_path("api::moderation", "moderation_list_users")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_and_login_do_not_persist_env_admin_role() {
    let Some(ephemeral) = EphemeralDatabase::create().await else {
        return;
    };
    let temp = TempDir::new();
    temp.stage_public_assets();

    // Premier démarrage sans ADMIN_EMAILS pour initialiser le schéma.
    let first_port = free_loopback_port();
    let mut first_command = server_command(temp.path(), first_port);
    first_command.env("DATABASE_URL", &ephemeral.url).env(
        "DIOXUS_PUBLIC_PATH",
        concat!(env!("CARGO_MANIFEST_DIR"), "/public"),
    );
    let mut first_child = first_command
        .spawn()
        .expect("lancement du serveur impossible");
    if !wait_until_ready(&mut first_child, first_port).await {
        let _ = first_child.kill().await;
        let output = first_child
            .wait_with_output()
            .await
            .expect("sortie du serveur impossible");
        panic!("le serveur n'a pas démarré : {}", combined_output(&output));
    }
    let _ = first_child.kill().await;
    let output = first_child
        .wait_with_output()
        .await
        .expect("sortie du serveur impossible");
    let text = combined_output(&output);
    assert!(
        !text.contains("panicked at"),
        "le serveur ne doit pas paniquer : {text}"
    );

    let db = Database::connect(connect_options(&ephemeral.url))
        .await
        .expect("connexion à la base de test impossible");
    let user_id = Uuid::now_v7();
    let email = "env-admin@example.com";
    let password = "motdepasse-test";
    let username = format!("env-admin-{}", &user_id.simple().to_string()[..8]);
    let password_hash = Argon2::default()
        .hash_password(password.as_bytes())
        .expect("hachage du mot de passe impossible")
        .to_string();
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO users (id, email, username, member_since) VALUES ($1, $2, $3, 0)",
        [user_id.into(), email.to_string().into(), username.into()],
    ))
    .await
    .expect("insertion utilisateur impossible");
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO user_creds (id, user_id, password_hash, must_change_password) \
         VALUES ($1, $2, $3, FALSE)",
        [Uuid::now_v7().into(), user_id.into(), password_hash.into()],
    ))
    .await
    .expect("insertion identifiants impossible");

    let role_query = || {
        let db = db.clone();
        async move {
            let row = db
                .query_one_raw(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "SELECT role FROM users WHERE id = $1",
                    [user_id.into()],
                ))
                .await
                .expect("lecture du rôle impossible")
                .expect("une ligne utilisateur attendue");
            row.try_get::<String>("", "role")
                .expect("rôle texte attendu")
        }
    };

    // Second démarrage avec l'email dans ADMIN_EMAILS : aucun rôle persisté.
    let second_port = free_loopback_port();
    let mut second_command = server_command(temp.path(), second_port);
    second_command
        .env("DATABASE_URL", &ephemeral.url)
        .env("ADMIN_EMAILS", email)
        .env(
            "DIOXUS_PUBLIC_PATH",
            concat!(env!("CARGO_MANIFEST_DIR"), "/public"),
        );
    let mut second_child = second_command
        .spawn()
        .expect("lancement du serveur impossible");
    if !wait_until_ready(&mut second_child, second_port).await {
        let _ = second_child.kill().await;
        let output = second_child
            .wait_with_output()
            .await
            .expect("sortie du serveur impossible");
        panic!("le serveur n'a pas démarré : {}", combined_output(&output));
    }

    assert_eq!(
        role_query().await,
        "user",
        "le démarrage ne doit pas persister le rôle admin de ADMIN_EMAILS"
    );

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .expect("client HTTP de test impossible");
    let body = serde_json::json!({
        "email": email,
        "password": password,
    })
    .to_string();
    let response = client
        .post(format!(
            "http://127.0.0.1:{second_port}{}",
            login_endpoint_path()
        ))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(
            reqwest::header::ORIGIN,
            format!("http://127.0.0.1:{second_port}"),
        )
        .body(body)
        .send()
        .await
        .expect("requête HTTP vers le serveur impossible");
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let session_cookie = response
        .headers()
        .get(reqwest::header::SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::to_string)
        .expect("la connexion doit ouvrir une session");

    assert_eq!(
        role_query().await,
        "user",
        "la connexion ne doit pas persister le rôle admin de ADMIN_EMAILS"
    );

    // Tant que l'email est listé, la session existante a bien le rôle admin effectif.
    let access_response = client
        .post(format!(
            "http://127.0.0.1:{second_port}{}",
            get_access_endpoint_path()
        ))
        .header(
            reqwest::header::ORIGIN,
            format!("http://127.0.0.1:{second_port}"),
        )
        .header(reqwest::header::COOKIE, &session_cookie)
        .send()
        .await
        .expect("requête HTTP vers le serveur impossible");
    assert_eq!(access_response.status(), reqwest::StatusCode::OK);
    let access_body = access_response
        .text()
        .await
        .expect("corps de réponse HTTP illisible");
    assert!(
        access_body.contains("\"is_admin\":true"),
        "accès admin effectif attendu via ADMIN_EMAILS : {access_body}"
    );

    let moderation_path = moderation_list_users_endpoint_path();
    let moderation_body = serde_json::json!({
        "search": "",
        "status": null,
        "page": 0,
    })
    .to_string();
    let moderation_response = client
        .post(format!("http://127.0.0.1:{second_port}{moderation_path}"))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(
            reqwest::header::ORIGIN,
            format!("http://127.0.0.1:{second_port}"),
        )
        .header(reqwest::header::COOKIE, &session_cookie)
        .body(moderation_body.clone())
        .send()
        .await
        .expect("requête HTTP vers le serveur impossible");
    assert_eq!(
        moderation_response.status(),
        reqwest::StatusCode::OK,
        "un admin via ADMIN_EMAILS doit accéder à la modération"
    );

    let _ = second_child.kill().await;
    let output = second_child
        .wait_with_output()
        .await
        .expect("sortie du serveur impossible");
    let text = combined_output(&output);
    assert!(
        !text.contains("panicked at"),
        "le serveur ne doit pas paniquer : {text}"
    );

    // Troisième démarrage sans ADMIN_EMAILS : la même session perd l'accès admin.
    let third_port = free_loopback_port();
    let mut third_command = server_command(temp.path(), third_port);
    third_command.env("DATABASE_URL", &ephemeral.url).env(
        "DIOXUS_PUBLIC_PATH",
        concat!(env!("CARGO_MANIFEST_DIR"), "/public"),
    );
    let mut third_child = third_command
        .spawn()
        .expect("lancement du serveur impossible");
    if !wait_until_ready(&mut third_child, third_port).await {
        let _ = third_child.kill().await;
        let output = third_child
            .wait_with_output()
            .await
            .expect("sortie du serveur impossible");
        panic!("le serveur n'a pas démarré : {}", combined_output(&output));
    }

    let access_response = client
        .post(format!(
            "http://127.0.0.1:{third_port}{}",
            get_access_endpoint_path()
        ))
        .header(
            reqwest::header::ORIGIN,
            format!("http://127.0.0.1:{third_port}"),
        )
        .header(reqwest::header::COOKIE, &session_cookie)
        .send()
        .await
        .expect("requête HTTP vers le serveur impossible");
    assert_eq!(access_response.status(), reqwest::StatusCode::OK);
    let access_body = access_response
        .text()
        .await
        .expect("corps de réponse HTTP illisible");
    assert!(
        access_body.contains("\"is_admin\":false"),
        "l'accès admin doit être révoqué après retrait de ADMIN_EMAILS : {access_body}"
    );

    let moderation_response = client
        .post(format!("http://127.0.0.1:{third_port}{moderation_path}"))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(
            reqwest::header::ORIGIN,
            format!("http://127.0.0.1:{third_port}"),
        )
        .header(reqwest::header::COOKIE, &session_cookie)
        .body(moderation_body)
        .send()
        .await
        .expect("requête HTTP vers le serveur impossible");
    assert_eq!(
        moderation_response.status(),
        reqwest::StatusCode::FORBIDDEN,
        "la session existante ne doit plus accéder à la modération après redémarrage"
    );

    assert_eq!(
        role_query().await,
        "user",
        "le redémarrage sans ADMIN_EMAILS ne doit pas modifier users.role"
    );

    let _ = db.close().await;
    let _ = third_child.kill().await;
    let output = third_child
        .wait_with_output()
        .await
        .expect("sortie du serveur impossible");
    let text = combined_output(&output);
    assert!(
        !text.contains("panicked at"),
        "le serveur ne doit pas paniquer : {text}"
    );

    ephemeral
        .cleanup()
        .await
        .expect("nettoyage de la base de test impossible");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_fails_on_conflicting_schema() {
    let Some(ephemeral) = EphemeralDatabase::create().await else {
        return;
    };

    let db = Database::connect(connect_options(&ephemeral.url))
        .await
        .expect("connexion à la base de test impossible");
    db.execute_unprepared("CREATE TABLE users (id INTEGER PRIMARY KEY)")
        .await
        .expect("création du schéma conflictuel impossible");
    let _ = db.close().await;

    let temp = TempDir::new();
    let (port, _) = two_loopback_ports();
    let mut command = server_command(temp.path(), port);
    command
        .env("DATABASE_URL", &ephemeral.url)
        .env("ADMIN_EMAILS", "admin@example.com")
        .env(
            "DIOXUS_PUBLIC_PATH",
            concat!(env!("CARGO_MANIFEST_DIR"), "/public"),
        );

    let output = wait_for_output(command, STARTUP_TIMEOUT).await;
    assert_clean_failure(&output, "Échec du démarrage");
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err(),
        "le serveur ne doit pas rester à l'écoute après un échec de démarrage"
    );

    let check = Database::connect(connect_options(&ephemeral.url))
        .await
        .expect("connexion de vérification impossible");
    let row = check
        .query_one_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT to_regclass('public.schema_migrations') IS NULL AS absent",
        ))
        .await
        .expect("vérification schema_migrations impossible")
        .expect("ligne attendue");
    assert!(
        row.try_get::<bool>("", "absent").expect("booléen attendu"),
        "une baseline refusée ne doit pas créer ni remplir schema_migrations"
    );
    let _ = check.close().await;

    ephemeral
        .cleanup()
        .await
        .expect("nettoyage de la base de test impossible");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_fails_on_0002_duplicate_email_guard_without_touching_data() {
    let Some(ephemeral) = EphemeralDatabase::create().await else {
        return;
    };

    let db = Database::connect(connect_options(&ephemeral.url))
        .await
        .expect("connexion à la base de test impossible");
    // Base existante post-phase 2 (schéma 0001) avec deux emails qui collisionnent
    // une fois normalisés : 0001 est baseline-markée puis 0002 doit abort avant de servir.
    db.execute_unprepared(include_str!("../migrations/0001_baseline.sql"))
        .await
        .expect("création du schéma baseline de test impossible");
    let first_user_id = Uuid::now_v7();
    let second_user_id = Uuid::now_v7();
    for (id, email, username) in [
        (first_user_id, "Collision@Example.com", "collision-un"),
        (second_user_id, "collision@example.com", "collision-deux"),
    ] {
        db.execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO users (id, email, username, member_since) VALUES ($1, $2, $3, 123)",
            [
                id.into(),
                email.to_string().into(),
                username.to_string().into(),
            ],
        ))
        .await
        .expect("insertion utilisateur en doublon canonique impossible");
    }
    let _ = db.close().await;

    let temp = TempDir::new();
    let port = free_loopback_port();
    let mut command = server_command(temp.path(), port);
    command.env("DATABASE_URL", &ephemeral.url).env(
        "DIOXUS_PUBLIC_PATH",
        concat!(env!("CARGO_MANIFEST_DIR"), "/public"),
    );

    let output = wait_for_output(command, STARTUP_TIMEOUT).await;
    assert_clean_failure(&output, "0002");
    let text = combined_output(&output);
    assert!(
        !text.contains("Collision@Example.com") && !text.contains("collision@example.com"),
        "les adresses email en collision ne doivent pas être journalisées : {text}"
    );
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err(),
        "le serveur ne doit pas servir quand 0002 échoue"
    );

    let check = Database::connect(connect_options(&ephemeral.url))
        .await
        .expect("connexion de vérification impossible");
    for (id, expected_email) in [
        (first_user_id, "Collision@Example.com"),
        (second_user_id, "collision@example.com"),
    ] {
        let row = check
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT email FROM users WHERE id = $1",
                [id.into()],
            ))
            .await
            .expect("lecture de l'utilisateur impossible")
            .expect("aucun compte ne doit être supprimé");
        assert_eq!(
            row.try_get::<String>("", "email").expect("email texte"),
            expected_email,
            "aucune fusion ni normalisation partielle sur 0002 échouée"
        );
    }

    let applied = check
        .query_all_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT version FROM schema_migrations ORDER BY version ASC",
        ))
        .await
        .expect("lecture de schema_migrations impossible");
    assert_eq!(
        applied.len(),
        1,
        "seul 0001 (baseline-mark) doit être enregistré ; 0002 a rollback"
    );
    assert_eq!(
        applied[0]
            .try_get::<String>("", "version")
            .expect("version texte"),
        "0001"
    );
    let _ = check.close().await;

    ephemeral
        .cleanup()
        .await
        .expect("nettoyage de la base de test impossible");
}
