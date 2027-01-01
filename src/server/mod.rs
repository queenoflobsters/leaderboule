/// Contrôle d'accès, rôles et sanctions
pub mod access;

/// Journaux d'activité et d'audit
pub mod audit;

/// Sous-système d'authentification
pub mod auth;

/// Configuration serveur chargée au démarrage
pub mod config;

/// Sous-système de communication avec la base de donnée
pub mod db;

/// Conversions d'erreurs serveur vers `AppError`
pub mod error;

/// Requêtes et mutations des parties et du calcul Elo
pub mod games;

/// Logique métier de la modération
pub mod moderation;

/// Entités SeaORM décrivant le schéma PostgreSQL
pub mod entities;

/// Sous-système pour communiquer avec l'API Helloasso
pub mod helloasso;

/// Classement, recherche et rang des joueurs
pub mod leaderboard;

/// Migrations SQL versionnées du schéma PostgreSQL (D1)
pub mod migrations;

/// Sous-système de gestion de l'elo
pub mod elo;

/// Utilitaires serveur
pub mod utils;

#[cfg(test)]
pub(crate) mod test_support;
