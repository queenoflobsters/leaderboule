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
    verify_public_assets().await?;
    Ok(())
}

/// Vérifie que les assets statiques critiques sont présents et non vides.
/// Sans ce contrôle, la page d'accueil renverrait silencieusement un fallback.
#[cfg(feature = "server")]
async fn verify_public_assets() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    for path in [
        "public/landing.html",
        "public/style.css",
        "public/theme-init.js",
    ] {
        let metadata = tokio::fs::metadata(path).await.map_err(|error| {
            std::io::Error::new(
                error.kind(),
                format!("asset public requis introuvable ou illisible : {path}"),
            )
        })?;
        if !metadata.is_file() || metadata.len() == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("asset public requis vide ou invalide : {path}"),
            )
            .into());
        }
    }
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

/// En-têtes de sécurité appliqués à toutes les réponses HTTP.
///
/// `script-src` conserve `'unsafe-inline'` car la SSR/hydratation de Dioxus
/// 0.7.10 émet des blocs inline non hachés ; les scripts externes restent
/// limités à `'self'`. Le `theme-init.js` externe évite tout script inline
/// statique dans les pages HTML.
#[cfg(feature = "server")]
mod security_headers {
    use dioxus::server::axum::{
        http::{HeaderName, HeaderValue},
        response::Response,
    };

    pub const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; \
        script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'; \
        style-src 'self' 'unsafe-inline'; \
        img-src 'self' data:; \
        font-src 'self'; \
        connect-src 'self'; \
        object-src 'none'; \
        base-uri 'self'; \
        form-action 'self'; \
        frame-ancestors 'none'";

    pub fn apply(response: &mut Response) {
        let headers = response.headers_mut();
        headers.insert(
            HeaderName::from_static("content-security-policy"),
            HeaderValue::from_static(CONTENT_SECURITY_POLICY),
        );
        headers.insert(
            HeaderName::from_static("x-content-type-options"),
            HeaderValue::from_static("nosniff"),
        );
        headers.insert(
            HeaderName::from_static("referrer-policy"),
            HeaderValue::from_static("strict-origin-when-cross-origin"),
        );
        headers.insert(
            HeaderName::from_static("permissions-policy"),
            HeaderValue::from_static("geolocation=(), microphone=(), camera=()"),
        );
        headers.insert(
            HeaderName::from_static("x-frame-options"),
            HeaderValue::from_static("DENY"),
        );
    }
}

/// Middleware Axum appliquant les en-têtes de sécurité à chaque réponse.
#[cfg(feature = "server")]
async fn apply_security_headers(
    request: dioxus::server::axum::extract::Request,
    next: dioxus::server::axum::middleware::Next,
) -> dioxus::server::axum::response::Response {
    let mut response = next.run(request).await;
    security_headers::apply(&mut response);
    response
}

/// Route de disponibilité (`/healthz`) : vérifie que la base initialisée au
/// démarrage répond encore, sans exposer de détail interne.
#[cfg(feature = "server")]
fn healthz_response<E>(
    result: Result<(), E>,
) -> (dioxus::server::axum::http::StatusCode, &'static str) {
    use dioxus::server::axum::http::StatusCode;

    match result {
        Ok(()) => (StatusCode::OK, "ok"),
        Err(_) => (StatusCode::SERVICE_UNAVAILABLE, "indisponible"),
    }
}

#[cfg(feature = "server")]
async fn healthz() -> impl dioxus::server::axum::response::IntoResponse {
    healthz_response(crate::server::db::ping().await)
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
    async fn serve_landing() -> Result<Html<String>, dioxus::server::axum::http::StatusCode> {
        let content = tokio::fs::read_to_string("public/landing.html")
            .await
            .map_err(|_| dioxus::server::axum::http::StatusCode::SERVICE_UNAVAILABLE)?;
        Ok(Html(content))
    }

    // Création et lancement du runtime du serveur
    dioxus::serve(|| async move {
        if let Err(error) = run_server_startup().await {
            tracing::error!("Échec du démarrage du serveur : {error}");
            std::process::exit(1);
        }

        // L'ordre des couches compte : dans Axum, `.layer` n'enveloppe que les
        // routes déjà enregistrées. Les en-têtes de sécurité sont donc ajoutés
        // en dernier pour couvrir aussi `/`, `/healthz` et les assets statiques.
        let router = dioxus::server::router(client::route::app)
            .layer(middleware::from_fn(auth::middleware::server_auth_guard))
            .route("/", get(serve_landing))
            .route("/healthz", get(healthz))
            .layer(middleware::from_fn(apply_security_headers));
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

    #[test]
    fn security_headers_cover_wasm_and_framing() {
        let csp = security_headers::CONTENT_SECURITY_POLICY;
        assert!(csp.contains("script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'"));
        assert!(csp.contains("frame-ancestors 'none'"));
        assert!(csp.contains("object-src 'none'"));
    }

    #[test]
    fn healthz_maps_ping_results() {
        use dioxus::server::axum::http::StatusCode;

        assert_eq!(healthz_response::<()>(Ok(())), (StatusCode::OK, "ok"));
        assert_eq!(
            healthz_response(Err(())),
            (StatusCode::SERVICE_UNAVAILABLE, "indisponible")
        );
    }

    #[test]
    fn theme_init_script_matches_theme_constants() {
        let script = include_str!("../public/theme-init.js");
        assert!(script.contains("\"leaderboule-theme\""));
        assert!(script.contains("#fff6e7") && script.contains("#1a1a1c"));
    }
}
