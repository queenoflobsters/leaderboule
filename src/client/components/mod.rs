//! Les composants réutilisables de l'application.

/// Bouton d'action générique
pub mod action_button;

/// Confirmation d'action destructive avec annulation et expiration
pub mod confirm_action;

/// Messages de retour, d'erreur et de chargement
pub mod feedback;

/// Bouton de filtre
pub mod filter_button;

/// Pour tourner les pages
pub mod page_switcher;

/// Barre pour la recherche et le tri
pub mod search_banner;

/// Carte de statistique partagée
pub mod stat_tile;

/// Saisie d'une équipe (score et joueurs), partagée entre nouvelle partie et modération
pub mod team_entry;

/// Badges de rôle, de statut et d'administrateur d'environnement
pub mod user_badges;

/// Icônes SVG en ligne teintées par `currentColor`
pub mod icons;
