//! Les composants réutilisables de l'application.

/// Bouton d'action générique
pub mod action_button;

/// Confirmation d'action destructive avec annulation et expiration
pub mod confirm_action;

/// Messages de retour, d'erreur et de chargement
pub mod feedback;

/// Bouton de filtre
pub mod filter_button;

/// Carte de partie et ligne de joueur partagées
pub mod game_card;

/// Lien de navigation de la barre latérale
pub mod nav_link;

/// En-tête de page partagé
pub mod page_header;

/// Pour tourner les pages
pub mod page_switcher;

/// En-tête et statistiques de profil partagés
pub mod profile;

/// Bouton d'icône pour rafraîchir une liste
pub mod refresh_button;

/// Barre pour la recherche et le tri
pub mod search_banner;

/// Champ de recherche partagé avec bouton d'effacement
pub mod search_input;

/// Carte de statistique partagée
pub mod stat_tile;

/// Saisie d'une équipe (score et joueurs), partagée entre nouvelle partie et modération
pub mod team_entry;

/// Badges de rôle, de statut et d'administrateur d'environnement
pub mod user_badges;

/// Carte utilisateur partagée entre le classement et la modération
pub mod user_card;

/// Icônes SVG en ligne teintées par `currentColor`
pub mod icons;
