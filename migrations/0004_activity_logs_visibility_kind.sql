-- Migration 0004 : autorise le type d'activité de visibilité de l'historique.
--
-- Migration additive forward-only appliquée dans sa propre transaction par
-- src/server/migrations.rs. Ne jamais modifier ce fichier une fois appliqué.

ALTER TABLE activity_logs
    DROP CONSTRAINT activity_logs_kind_valid;

ALTER TABLE activity_logs
    ADD CONSTRAINT activity_logs_kind_valid CHECK (
        kind IN (
            'login',
            'logout',
            'game_recorded',
            'username_changed',
            'password_changed',
            'game_history_visibility_changed',
            'sanction'
        )
    );
