use dioxus::prelude::*;

use crate::client::{
    components::{icons::IconShield, page_header::PageHeader},
    route::Route,
};

/// Hub de modération : trois destinations sans requête de données.
#[component]
pub fn Moderation() -> Element {
    rsx! {
        div { class: "moderation-container moderation-hub-page route-container",
            PageHeader {
                title: "Modération".to_string(),
                subtitle: Some(
                    "Choisissez une destination : éditer les parties, gérer les utilisateurs ou consulter l'historique."
                        .to_string(),
                ),
                icon: Some(rsx! { IconShield {} }),
            }

            nav { class: "moderation-hub", aria_label: "Destinations de modération",
                Link { class: "moderation-hub-card", to: Route::ModerationGames {},
                    span { class: "moderation-hub-card-title", "Éditeur de parties" }
                    span { class: "moderation-hub-card-description",
                        "Recherchez une partie par joueur ou identifiant, puis corrigez-la."
                    }
                    span { class: "moderation-hub-card-action", "Voir les parties →" }
                }
                Link { class: "moderation-hub-card", to: Route::ModerationUsers {},
                    span { class: "moderation-hub-card-title", "Liste des utilisateurs" }
                    span { class: "moderation-hub-card-description",
                        "Inspectez les comptes, corrigez les statistiques et gérez les rôles et sanctions."
                    }
                    span { class: "moderation-hub-card-action", "Voir les utilisateurs →" }
                }
                Link { class: "moderation-hub-card", to: Route::ModerationHistory {},
                    span { class: "moderation-hub-card-title", "Historique" }
                    span { class: "moderation-hub-card-description",
                        "Consultez les dernières actions de modération."
                    }
                    span { class: "moderation-hub-card-action", "Voir l'historique →" }
                }
            }
        }
    }
}
