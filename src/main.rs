//! ENTRYPOINT
//!
//! Bienvenue sur le code de Leaderboule,
//! l'application de de classement et d'élo du club de pétanque de l'INSA de Lyon
//! Les variables et le code sont écrits en anglais par convention et habitude mais
//! je tente de faire des commentaires en français.
//! Désolé pour les fautes je suis pas particulièrement concentré
//!
//! Écrit et maintenu par Gabriel Gonguet,
//! Secrétaire général du comité centrale du partie de la pétanque

/// Module pour le code du serveur,
/// maintenu derrière un config guard
#[cfg(feature = "server")]
mod server;

/// Module pour l'intéraction entre le serveur et le client
mod api;

/// Module contenant le code de l'application client
mod client;

/// Initialise la configuration et la base de données avant de servir la
/// moindre requête. Toute erreur doit faire échouer le démarrage.
#[cfg(feature = "server")]
async fn run_server_startup() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let config = crate::server::config::init_from_env()?;
    if let Some(warning) = &config.helloasso_warning {
        dioxus::logger::tracing::warn!("{warning}");
    }
    crate::server::db::init().await?;
    Ok(())
}

/// Résume une erreur de chargement du `.env` sans exposer le contenu des lignes.
#[cfg(feature = "server")]
fn dotenv_error_summary(error: &dotenvy::Error) -> String {
    match error {
        dotenvy::Error::LineParse(_, col) => format!("erreur de syntaxe à la colonne {col}"),
        dotenvy::Error::Io(io_error) => format!("erreur d'E/S ({:?})", io_error.kind()),
        dotenvy::Error::EnvVar(_) => "variable d'environnement invalide".to_string(),
        _ => "erreur inconnue".to_string(),
    }
}

/// Entry point du serveur
#[cfg(feature = "server")]
fn main() {
    use crate::server::auth;
    use dioxus::logger::tracing;
    use dioxus::server::axum::{middleware, response::Html, routing::get};

    // Lis les variables d'environnement du .env avant le logger pour que
    // celui-ci puisse être configuré depuis le fichier.
    let dotenv_result = dotenvy::dotenv();

    // Initialise le logger
    dioxus::logger::initialize_default();

    if let Err(error) = dotenv_result {
        tracing::warn!("Fichier .env non chargé : {}", dotenv_error_summary(&error));
    }

    // Route servant un page HTML static pour l'accueil
    async fn serve_landing() -> Html<String> {
        let content = tokio::fs::read_to_string("public/landing.html")
            .await
            .unwrap_or_else(|_| String::from(
                "<h1>Page d'accueil indisponible</h1><p>Le contenu de la page d'accueil est introuvable.</p>"
            ));
        Html(content)
    }

    // Création et lancement du runtime du serveur
    dioxus::serve(|| async move {
        if let Err(error) = run_server_startup().await {
            tracing::error!("Échec du démarrage du serveur : {error}");
            std::process::exit(1);
        }

        let router = dioxus::server::router(client::route::app)
            .layer(middleware::from_fn(auth::middleware::server_auth_guard))
            .route("/", get(serve_landing));
        Ok(router)
    });
}

/// Entrypoint de l'application
#[cfg(not(feature = "server"))]
fn main() {
    dioxus::launch(client::route::app);
}

#[cfg(all(test, feature = "server"))]
mod tests {
    use super::*;

    #[test]
    fn dotenv_error_summary_hides_raw_line() {
        let error =
            dotenvy::Error::LineParse("HELLOASSO_CLIENT_SECRET=super-secret-value".to_string(), 42);
        let summary = dotenv_error_summary(&error);
        assert!(!summary.contains("super-secret-value"));
        assert!(summary.contains("colonne 42"));
    }

    #[test]
    fn dotenv_error_summary_hides_env_var_value() {
        let error =
            dotenvy::Error::EnvVar(std::env::VarError::NotUnicode("super-secret-value".into()));
        let summary = dotenv_error_summary(&error);
        assert!(!summary.contains("super-secret-value"));
    }
}
