//! Erreur applicative partagée entre le serveur et le client.

use std::fmt;

use dioxus::fullstack::{AsStatusCode, ServerFnError, StatusCode};
use serde::{Deserialize, Serialize};

const FORBIDDEN_MESSAGE: &str = "Accès refusé.";
const NOT_FOUND_MESSAGE: &str = "Ressource introuvable.";

/// Erreur typée traversant la frontière server function.
///
/// Les détails techniques restent côté serveur : les variantes ne contiennent
/// que des messages destinés à l'utilisateur.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AppError {
    Validation {
        field: Option<String>,
        message: String,
    },
    InvalidCredentials {
        message: String,
    },
    Unauthenticated,
    Forbidden {
        message: String,
    },
    NotFound {
        message: String,
    },
    Conflict {
        message: String,
    },
    RateLimited {
        retry_after_secs: Option<u64>,
    },
    ServiceUnavailable {
        message: String,
    },
    Network,
    Internal,
}

impl AppError {
    /// Vrai pour une session absente ou expirée : l'interface doit renvoyer
    /// vers l'écran de connexion.
    pub fn requires_login(&self) -> bool {
        matches!(self, Self::Unauthenticated)
    }

    /// Vrai pour un accès interdit (garde de modération, etc.).
    pub fn is_forbidden(&self) -> bool {
        matches!(self, Self::Forbidden { .. })
    }

    /// Vrai pour une erreur transitoire réseau ou d'indisponibilité amont.
    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::Network | Self::ServiceUnavailable { .. })
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AppError::Validation { message, .. }
            | AppError::InvalidCredentials { message }
            | AppError::Forbidden { message }
            | AppError::NotFound { message }
            | AppError::Conflict { message }
            | AppError::ServiceUnavailable { message } => f.write_str(message),
            AppError::Unauthenticated => {
                f.write_str("Vous devez être connecté pour effectuer cette action.")
            }
            AppError::RateLimited {
                retry_after_secs: Some(seconds),
            } => write!(f, "Trop de tentatives. Réessayez dans {seconds} secondes."),
            AppError::RateLimited {
                retry_after_secs: None,
            } => f.write_str("Trop de tentatives. Réessayez plus tard."),
            AppError::Network => f.write_str(
                "Impossible de joindre le serveur. Vérifiez votre connexion et réessayez.",
            ),
            AppError::Internal => {
                f.write_str("Une erreur interne est survenue. Veuillez réessayer.")
            }
        }
    }
}

impl AsStatusCode for AppError {
    fn as_status_code(&self) -> StatusCode {
        match self {
            AppError::Validation { .. } => StatusCode::BAD_REQUEST,
            AppError::InvalidCredentials { .. } | AppError::Unauthenticated => {
                StatusCode::UNAUTHORIZED
            }
            AppError::Forbidden { .. } => StatusCode::FORBIDDEN,
            AppError::NotFound { .. } => StatusCode::NOT_FOUND,
            AppError::Conflict { .. } => StatusCode::CONFLICT,
            AppError::RateLimited { .. } => StatusCode::TOO_MANY_REQUESTS,
            AppError::ServiceUnavailable { .. } => StatusCode::SERVICE_UNAVAILABLE,
            AppError::Network | AppError::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

impl From<ServerFnError> for AppError {
    fn from(error: ServerFnError) -> Self {
        match error {
            ServerFnError::Request(_) | ServerFnError::StreamError(_) => AppError::Network,
            ServerFnError::ServerError { code: 429, .. } => AppError::RateLimited {
                retry_after_secs: None,
            },
            ServerFnError::ServerError {
                code: 401,
                details: None,
                ..
            } => AppError::Unauthenticated,
            ServerFnError::ServerError {
                code: 403,
                details: None,
                ..
            } => AppError::Forbidden {
                message: FORBIDDEN_MESSAGE.to_string(),
            },
            ServerFnError::ServerError {
                code: 404,
                details: None,
                ..
            } => AppError::NotFound {
                message: NOT_FOUND_MESSAGE.to_string(),
            },
            _ => AppError::Internal,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::AppError;
    use dioxus::fullstack::body::to_bytes;
    use dioxus::fullstack::encoding::{Encoding, JsonEncoding};
    use dioxus::fullstack::{
        AsStatusCode, ErrorPayload, MakeAxumError, RequestDecodeErr, RequestError, ServerFnDecoder,
        ServerFnError, StatusCode,
    };
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    fn block_on<F: Future>(future: F) -> F::Output {
        let waker = Waker::noop();
        let mut context = Context::from_waker(waker);
        let mut future = pin!(future);
        loop {
            match future.as_mut().poll(&mut context) {
                Poll::Ready(output) => return output,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }

    fn all_variants() -> Vec<AppError> {
        vec![
            AppError::Validation {
                field: Some("email".to_string()),
                message: "Email invalide".to_string(),
            },
            AppError::InvalidCredentials {
                message: "Mot de passe incorrect.".to_string(),
            },
            AppError::Unauthenticated,
            AppError::Forbidden {
                message: "Accès refusé.".to_string(),
            },
            AppError::NotFound {
                message: "Ressource introuvable.".to_string(),
            },
            AppError::Conflict {
                message: "Conflit".to_string(),
            },
            AppError::RateLimited {
                retry_after_secs: Some(30),
            },
            AppError::RateLimited {
                retry_after_secs: None,
            },
            AppError::ServiceUnavailable {
                message: "Service indisponible".to_string(),
            },
            AppError::Network,
            AppError::Internal,
        ]
    }

    #[test]
    fn app_error_serde_round_trip() {
        for error in all_variants() {
            let bytes = JsonEncoding::to_bytes(&error).expect("sérialisation JSON");
            let decoded: AppError =
                JsonEncoding::decode(bytes).expect("désérialisation JSON de AppError");
            assert_eq!(decoded, error);
        }
    }

    #[test]
    fn app_error_status_codes_match_contract() {
        let cases = [
            (AppError::Unauthenticated, StatusCode::UNAUTHORIZED),
            (
                AppError::Validation {
                    field: None,
                    message: String::new(),
                },
                StatusCode::BAD_REQUEST,
            ),
            (
                AppError::InvalidCredentials {
                    message: String::new(),
                },
                StatusCode::UNAUTHORIZED,
            ),
            (
                AppError::Forbidden {
                    message: String::new(),
                },
                StatusCode::FORBIDDEN,
            ),
            (
                AppError::NotFound {
                    message: String::new(),
                },
                StatusCode::NOT_FOUND,
            ),
            (
                AppError::Conflict {
                    message: String::new(),
                },
                StatusCode::CONFLICT,
            ),
            (
                AppError::RateLimited {
                    retry_after_secs: None,
                },
                StatusCode::TOO_MANY_REQUESTS,
            ),
            (
                AppError::ServiceUnavailable {
                    message: String::new(),
                },
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (AppError::Network, StatusCode::INTERNAL_SERVER_ERROR),
            (AppError::Internal, StatusCode::INTERNAL_SERVER_ERROR),
        ];

        for (error, expected) in cases {
            assert_eq!(error.as_status_code(), expected, "statut de {error:?}");
        }
    }

    #[test]
    fn client_helpers_classify_login_forbidden_and_retryable_errors() {
        assert!(AppError::Unauthenticated.requires_login());
        assert!(!AppError::Internal.requires_login());

        assert!(AppError::Forbidden {
            message: "Accès refusé.".to_string(),
        }
        .is_forbidden());
        assert!(!AppError::Unauthenticated.is_forbidden());

        assert!(AppError::Network.is_retryable());
        assert!(AppError::ServiceUnavailable {
            message: "Service indisponible".to_string(),
        }
        .is_retryable());
        assert!(!AppError::Validation {
            field: None,
            message: "Invalide".to_string(),
        }
        .is_retryable());
    }

    #[test]
    fn server_fn_transport_failures_map_to_network() {
        let request_error = ServerFnError::Request(RequestError::Request("secret".to_string()));
        assert_eq!(AppError::from(request_error), AppError::Network);

        let stream_error = ServerFnError::StreamError("secret".to_string());
        assert_eq!(AppError::from(stream_error), AppError::Network);
    }

    #[test]
    fn server_fn_statuses_map_to_canonical_variants_without_copying_messages() {
        assert_eq!(
            AppError::from(ServerFnError::ServerError {
                message: "raw details".to_string(),
                code: 401,
                details: None,
            }),
            AppError::Unauthenticated
        );

        let forbidden = AppError::from(ServerFnError::ServerError {
            message: "raw internal forbidden detail".to_string(),
            code: 403,
            details: None,
        });
        assert_eq!(
            forbidden,
            AppError::Forbidden {
                message: "Accès refusé.".to_string(),
            }
        );
        assert!(!forbidden.to_string().contains("raw internal"));

        let not_found = AppError::from(ServerFnError::ServerError {
            message: "raw internal not found detail".to_string(),
            code: 404,
            details: None,
        });
        assert_eq!(
            not_found,
            AppError::NotFound {
                message: "Ressource introuvable.".to_string(),
            }
        );
        assert!(!not_found.to_string().contains("raw internal"));

        assert_eq!(
            AppError::from(ServerFnError::ServerError {
                message: "raw".to_string(),
                code: 429,
                details: None,
            }),
            AppError::RateLimited {
                retry_after_secs: None,
            }
        );
    }

    #[test]
    fn remaining_server_fn_errors_map_to_internal_without_source_details() {
        for error in [
            ServerFnError::ServerError {
                message: "SELECT secret FROM users".to_string(),
                code: 500,
                details: None,
            },
            ServerFnError::ServerError {
                message: "raw framework error".to_string(),
                code: 400,
                details: None,
            },
            ServerFnError::Deserialization("raw deserialization".to_string()),
            ServerFnError::Registration("raw registration".to_string()),
            ServerFnError::MiddlewareError("raw middleware".to_string()),
        ] {
            let converted = AppError::from(error);
            assert_eq!(converted, AppError::Internal);
            assert!(!converted.to_string().contains("raw"));
            assert!(!converted.to_string().contains("SELECT"));
        }
    }

    #[test]
    fn app_error_display_renders_canonical_client_copy() {
        let cases = [
            (
                AppError::Validation {
                    field: Some("email".to_string()),
                    message: "Email invalide".to_string(),
                },
                "Email invalide",
            ),
            (
                AppError::InvalidCredentials {
                    message: "Mot de passe incorrect.".to_string(),
                },
                "Mot de passe incorrect.",
            ),
            (
                AppError::Unauthenticated,
                "Vous devez être connecté pour effectuer cette action.",
            ),
            (
                AppError::Forbidden {
                    message: "Accès refusé.".to_string(),
                },
                "Accès refusé.",
            ),
            (
                AppError::NotFound {
                    message: "Ressource introuvable.".to_string(),
                },
                "Ressource introuvable.",
            ),
            (
                AppError::Conflict {
                    message: "Conflit".to_string(),
                },
                "Conflit",
            ),
            (
                AppError::RateLimited {
                    retry_after_secs: Some(30),
                },
                "Trop de tentatives. Réessayez dans 30 secondes.",
            ),
            (
                AppError::RateLimited {
                    retry_after_secs: None,
                },
                "Trop de tentatives. Réessayez plus tard.",
            ),
            (
                AppError::ServiceUnavailable {
                    message: "Service indisponible".to_string(),
                },
                "Service indisponible",
            ),
            (
                AppError::Network,
                "Impossible de joindre le serveur. Vérifiez votre connexion et réessayez.",
            ),
            (
                AppError::Internal,
                "Une erreur interne est survenue. Veuillez réessayer.",
            ),
        ];

        for (error, expected) in cases {
            assert_eq!(error.to_string(), expected);
        }
    }

    #[test]
    fn dioxus_typed_error_round_trip_uses_framework_payload_and_decode_err() {
        for error in all_variants() {
            let status = error.as_status_code();

            // Le serveur Dioxus encode l'erreur typée en ErrorPayload
            // { message, code, data: Some(AppError) }.
            let response = (&&&ServerFnDecoder::<Result<(), AppError>>::new())
                .make_axum_error(Err(error.clone()));
            assert_eq!(response.status(), status, "statut HTTP de {error:?}");

            let body = block_on(to_bytes(response.into_body(), usize::MAX))
                .expect("lecture du corps de réponse");
            let payload: ErrorPayload<AppError> =
                JsonEncoding::decode(body).expect("ErrorPayload Dioxus décodable");
            let payload_json = serde_json::to_value(&payload).expect("sérialisation ErrorPayload");

            let expected_message = error.to_string();
            assert_eq!(
                payload_json["code"].as_u64(),
                Some(u64::from(status.as_u16()))
            );
            assert_eq!(
                payload_json["message"].as_str(),
                Some(expected_message.as_str())
            );
            assert_eq!(
                payload_json["data"],
                serde_json::to_value(&error).expect("sérialisation AppError")
            );

            // Côté client, RequestDecodeErr désérialise ErrorPayload.data en AppError.
            let server_error = ServerFnError::ServerError {
                message: expected_message,
                code: status.as_u16(),
                details: Some(payload_json["data"].clone()),
            };
            let decoded: Result<(), AppError> = block_on(
                (&&&ServerFnDecoder::<Result<(), AppError>>::new())
                    .decode_client_err(Ok(Err(server_error))),
            );
            assert_eq!(decoded, Err(error));
        }
    }
}
