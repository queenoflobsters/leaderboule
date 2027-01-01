# AGENTS.md

Leaderboule is a single Rust binary crate: Dioxus 0.7.10 fullstack + SeaORM 2 + PostgreSQL 17.
`README.md` is the setup/deploy reference; the notes below are the non-obvious parts.

## Project shape

- `src/main.rs` has two entrypoints selected by `feature = "server"`: Axum server vs wasm client.
- `src/api/` is shared client/server code and contains the `#[server]` functions. `src/server/` is server-only; `src/client/` is the UI.
- SeaORM/tokio/uuid/argon2 are only available for non-wasm targets. Do not import them from shared or client code.
- Dioxus is pinned to `=0.7.10`; the Dockerfile installs the matching Dioxus CLI.
- `src/server/elo.rs` implements the custom Pétanque Elo engine documented in `ELO_SYSTEM.md` (team dispersion, margin-of-victory, dynamic placement, individual weighting). Pure unit tests live alongside their modules (including `elo.rs`, `auth.rs`, `db.rs`, `api/validation.rs`, and `api/pagination.rs`) and run with `cargo test --no-default-features --features server`.
- `PUBLIC_ORIGIN` (comma-separated HTTP(S) origins, normalized with default ports) is loaded eagerly in `server/config.rs`: required in release builds, defaulting to `http://localhost:8080` in debug when unset (set `http://localhost:${APP_PORT}` when `APP_PORT != 8080`). `server_auth_guard` checks `Origin`/`Host` on state-changing `/api/*` requests before session/DB work; `X-Forwarded-*` headers are ignored and there is deliberately no app-level rate limiter (D7). Sous `dx serve`, la CLI Dioxus réécrit `Host` vers l'adresse interne `IP:PORT` ; `config` n'accepte cette autorité que si `DIOXUS_CLI_ENABLED=true` et `DIOXUS_DEVSERVER_PORT` sont définis (jamais en production), et `PUBLIC_ORIGIN` reste l'origine du navigateur.
- Auth/session rules: transient DB errors never delete a session; self-service password changes revoke other sessions while keeping the current one; logout clears the cookie even if session deletion fails; passwords are capped at 128 characters before Argon2; admin resets issue a one-time 64-hex temporary password (`user_creds.must_change_password = true`), revoke all sessions, and `login` returns `LoginOutcome::PasswordChangeRequired` without session/cookie until `complete_password_change` atomically rotates the credential, clears the flag, revokes stale sessions, creates the normal session, and logs `password_changed`/`login`; accounts without a `user_creds` row cannot claim a password and require an admin reset. Account creation inserts the user and credentials in one transaction; expired sessions are deleted on presentation and by a single periodic cleanup task spawned from `db::init()` (fixed interval, `db::get()` errors logged without panic); username uniqueness conflicts use typed `DbErr`/constraint inspection instead of error-string matching.
- Shared API contracts: every `#[server]` function returns `Result<T, AppError>` directly (no nested `Result<Result<...>>` and no API-visible `ServerFnError`); shared `AppError` lives in `src/api/error.rs`, shared pure validators (email, username, password, search/page bounds, game rules) in `src/api/validation.rs`, and the pagination contract `Page<T> { items, page, total }` in `src/api/pagination.rs`. Server-only `DbErr`/reqwest/Argon2/config conversions and structured sanitized logging live in `src/server/error.rs`; `db::db_err` returns `AppError::Internal` and raw internals never cross the wire. Authenticated server functions use `auth::session::require_from_extension`/`require_user`; the middleware caches the validated user in request extensions for `get_access`/`require_admin`, which still checks the admin role explicitly. Client call sites consume `AppError` via its canonical `Display` and `requires_login`/`is_forbidden`/`is_retryable` helpers.
- Backend layout/observability: `src/server/db.rs` keeps connection/init/error/helpers and re-exports moved query modules `games.rs` and `leaderboard.rs`; `src/server/moderation/` splits users/games/sanctions/queries; `UserWithElo` lives in `elo.rs`. Error logs use structured `operation`/`cause` fields with sanitized DB descriptors (`describe_db_error`), no SQL query text or PII; keep `sqlx_logging(false)`.
- User-facing copy and most comments are French; keep that language unless asked otherwise.

## Commands

```bash
# Database for local development
docker compose up -d postgres
podman-compose up -d postgres

# Dev server (loads .env via dotenvy)
dx serve

# Fast verification
cargo check --all-targets
cargo check --target wasm32-unknown-unknown --no-default-features --features web
cargo clippy --all-targets
cargo fmt --all -- --check
cargo test --no-default-features --features server
dx check --web

# Full web + server bundle (also validates assets/CSS)
dx build --web --release
```

- `cargo fmt --all` is clean and enforced: CI and the local verification checklist run `cargo fmt --all -- --check`. Format all Rust code with rustfmt.
- `cargo test --no-default-features --features server` runs the pure unit tests, subprocess startup tests in `tests/` (missing `DATABASE_URL`, unreachable DB, and bad config run unconditionally; startup success and migration/baseline failure are `TEST_DATABASE_URL`-gated), plus `TEST_DATABASE_URL`-gated PostgreSQL DB tests (smoke, migrations/D6, auth/D4/D5, concurrency/3b, shared validation/error boundaries); DB tests skip cleanly when it is unset and fail if `REQUIRE_DB_TESTS` is set without `TEST_DATABASE_URL` (CI DB job). Shared test-only helpers live in `src/server/test_support.rs` and use isolated ephemeral schemas (`TestDatabase::create_migrated()` provisions them through the D1 migration runner; `TestDatabase::create()` leaves a bare schema for legacy-schema tests), never the global `DB` `OnceCell` and never live Helloasso; `tests/` startup tests spawn the binary against an isolated throwaway database and a temp cwd without `.env`. Local DB runs use a dedicated base database (e.g. `docker compose exec postgres createdb -U leaderboule leaderboule_test` once, then `TEST_DATABASE_URL=postgres://leaderboule:leaderboule@127.0.0.1:5432/leaderboule_test`), never the dev `leaderboule` database itself.
- Unknown-email login calls the real Helloasso API. For local auth tests, seed users directly in PostgreSQL instead.

## Database

- `DATABASE_URL` must be a full `postgres://user:password@host:port/database` URL; it is required and validated at eager startup (no hardcoded fallback).
- Schema is managed by versioned SQL migrations in `migrations/` (`0001_baseline.sql`, then additive `0002_integrity_and_indexes.sql`, …), embedded via `include_str!` in the ordered `MIGRATIONS` list of `src/server/migrations.rs` (`src/init.sql` is removed; `migrations/` must be present at compile time). Never edit an already-applied migration file: add a new `NNNN_description.sql` migration and register it at the end of `MIGRATIONS`.
- D1 runner (`server/migrations.rs`): opens its own dedicated single-session pool (`max_connections(1)`, no `statement_timeout`/lifetime recycling so session lock and DDL finish), takes PostgreSQL session `pg_advisory_lock` for the whole run, and applies each pending migration in its own transaction together with its `schema_migrations (version, name, checksum, applied_at)` row using SHA-256 checksums. Already-applied rows are checked as a contiguous prefix with matching checksums (drift or unknown versions abort).
- Existing DB without `schema_migrations` rows (or without `schema_migrations`) that already has `users` (detected with search-path-relative `to_regclass('users')`): in one transaction the runner runs idempotent `ALTER TABLE user_creds ADD COLUMN IF NOT EXISTS must_change_password BOOLEAN NOT NULL DEFAULT FALSE`, verifies baseline tables/columns (including generated `games_lost`/`win_ratio` and `must_change_password` default) and the `users_sync_best_elo` trigger, and inserts `0001_baseline` **without replaying its DDL**, then applies `0002+` (including email normalization + `lower(email)` unique index). Fresh DBs apply `0001_baseline` then `0002+` normally. Baseline verification failure, checksum drift, `0002` duplicate-email preflight failure, or SQL error aborts startup with non-zero exit and never resets/wipes the database. Back up (`pg_dump`) and rehearse on a prod schema clone before the first production migration rollout.
- Startup is eager and fail-fast: `src/main.rs::run_server_startup()` validates config and calls `db::init()` (connects app pool with pool settings, runs `migrations::run`, sets `DB`) before building the router, exiting non-zero on failure. `server/db.rs::get()` is a non-lazy `Result` lookup that never triggers bootstrap or panics.
- Pool sizing/timeouts are optional `DB_*` env vars parsed in `config.rs` (`PoolConfig`, documented in `.env.example`): `DB_MAX_CONNECTIONS` (10), `DB_MIN_CONNECTIONS` (1), `DB_CONNECT_TIMEOUT_SECS` (10), `DB_ACQUIRE_TIMEOUT_SECS` (10), `DB_IDLE_TIMEOUT_SECS` (300), `DB_MAX_LIFETIME_SECS` (1800), `DB_STATEMENT_TIMEOUT_SECS` (30). Invalid values (including non-positive values except `DB_MIN_CONNECTIONS=0`, and `min > max`) fail startup naming the variable without its raw value.
- Emails (D6): shared pure `normalize_email` in `src/api/validation.rs` (`trim` + lowercase) is applied at server entry/lookup/rotation boundaries, user creation, Helloasso `get_adherent`/`aggregate_payers`, `ADMIN_EMAILS` parsing/matching, and `db::get_user_by_email*`. Stored `users.email` is canonical; `0002` normalizes legacy rows in place (aborting on any `lower(btrim(email))` collision before updating) and creates `users_email_lower_unique_idx ON users (lower(email))` while keeping `users_email_unique`. Lookups filter `email = normalized`; display/search rely on canonical stored values (`ILIKE` search unchanged). `src/client/login.rs` mirrors `normalize_email` on submit for UX only (server stays authoritative).
- `games_lost` and `win_ratio` are PostgreSQL generated columns; `best_elo` is maintained by a trigger. Do not write those columns through SeaORM, except moderation `update_stats` which deliberately overrides `best_elo` manually (the trigger still enforces `GREATEST(best_elo, elo)`).
- Concurrency rules: `register_game` checks/cooldown-rechecks, locks participant user rows in ID order and computes Elo in one transaction; `update_game`/`delete_game` lock the game row `FOR UPDATE` then affected user rows in ID order; `update_stats` locks the target user row; all these 3b DB entry points have explicit-connection `*_with_db`/`*_with_conn` variants used by DB tests while existing public `db::get()` wrappers keep their signatures. `list_games` matches game IDs by exact UUID (no `g.id::text ILIKE`) and counts total separately so out-of-range pages keep `total`; game history orders by `played_at DESC, id DESC`.
- Moderation adds `users.role` / `users.status` and the `activity_logs` / `audit_logs` tables. `UserRole` and `UserStatus` are shared enums mapped to text columns by SeaORM.
- `ADMIN_EMAILS` is a comma-separated list of emails parsed/validated once at startup (trimmed, lowercased, deduplicated) into runtime config; changes apply on the next restart. Empty comma entries are ignored; malformed entries fail eager startup (raw value not logged). It is a runtime admin override only: effective admin is `users.role == 'admin' || email in ADMIN_EMAILS`, never persisted to `users.role` at startup/login/user creation (promoting an env-only admin to `Admin` is a no-op and never writes the role). Removing an email revokes the override for subsequent requests without touching the DB; persisted `role = 'admin'` rows (including legacy rows promoted by the old sync) stay admin until manually demoted. While listed, moderation refuses to demote or sanction the email; once removed, that protection lifts and ordinary rules (including demotion and sanction) apply. Keep at least one persisted `role = 'admin'` row before removing env-only admins: an env-only admin can demote the last persisted admin, leaving no persisted admin after restart (manual DB recovery).
- Helloasso reads `HELLOASSO_CLIENT_ID`, `HELLOASSO_CLIENT_SECRET`, `HELLOASSO_SLUG`, and `HELLOASSO_FORM_SLUG` through fallible startup config (`server/config.rs`); missing/invalid values only log a startup warning (no secret values) and make unknown-email login return a user-safe 503, never panic. Both compose files forward all four variables, and `.env.example` lists the dev/prod variables.

## Frontend / CSS

- There is one global stylesheet: `assets/style/main.css`, imported once in `src/client/route.rs`.
- Do not add per-component `document::Stylesheet` imports or Tailwind. Tailwind was removed.
- The static landing page is separate: `public/landing.html` + `public/style.css`. The server reads `public/landing.html` relative to the working directory.
- Theming uses CSS custom properties with `color-scheme` + `light-dark()` on `:root` (`data-theme` = `light` / `dark` / `system` on `<html>`). Theme state and `localStorage` (`leaderboule-theme`) live in `src/client/theme.rs`; inline scripts in `index.html` and `public/landing.html` set `data-theme` before first paint. Keep the `theme-color` hex values in `src/client/theme.rs` and both scripts in sync with `--color-bg`.
- Icons are inline SVG components in `src/client/components/icons.rs` using `currentColor`.
- Fonts are self-hosted under `public/fonts/` (Ubuntu 400/500/700, latin subset) and referenced as `/fonts/...` in `assets/style/main.css` and `public/style.css`; the manifest is `public/manifest.json` served at `/manifest.json` and linked from both HTML files.
- `index.html` uses the Dioxus CLI `{app_title}` placeholder populated from `Dioxus.toml`'s `title` (the CLI appends the configured title before `</title>` when no placeholder is present).
- `src_txt/` is generated by `./cp_mv.sh`, gitignored, and must not be edited.

## Build / deploy gotchas

- The release profile must keep `strip = "debuginfo"`. `strip = true` breaks `dx bundle`/wasm-bindgen on the current toolchain.
- The Dockerfile deliberately builds a dummy app to cache dependencies, then deletes **all** `leaderboule*` artifacts and `target/dx` before the real build. Do not simplify steps 9-12 or remove the final `grep` assertions; otherwise the dummy app can be shipped.
- `podman-compose up --build` does not recreate a container when only the image changes. Use `podman-compose up --build --force-recreate`, or `podman-compose down` then `up --build`. Check `podman ps` if the served asset still looks old.
- `compose-infra.yaml` is the production/Traefik path: it pulls the CI-built `latest` image, needs the external `traefik-network`, and expects `HOST`, `POSTGRES_*`, and Helloasso env vars.
- CI runs a `test` stage on merge requests and the default branch (`cargo check`, wasm check, `cargo clippy`, `cargo fmt --all -- --check`, server tests, `dx check --web`) plus a PostgreSQL 17 service-container DB test job; only the default branch builds/pushes the Docker image.
