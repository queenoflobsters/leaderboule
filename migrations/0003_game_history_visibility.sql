-- Migration 0003 : visibilité de l'historique des parties sur les pages de profil.
--
-- Migration additive forward-only appliquée dans sa propre transaction par
-- src/server/migrations.rs. Par défaut, les autres joueurs voient les parties.

ALTER TABLE users ADD COLUMN show_game_history BOOLEAN NOT NULL DEFAULT TRUE;
