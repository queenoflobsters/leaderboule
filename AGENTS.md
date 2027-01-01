# AGENTS.md

Leaderboule is a single Rust binary crate: Dioxus 0.7.10 fullstack + SeaORM 2 + PostgreSQL 17.
`README.md` is the setup/deploy reference; the notes below are the non-obvious parts.

## Project shape

- `src/main.rs` has two entrypoints selected by `feature = "server"`: Axum server vs wasm client.
- `src/api/` is shared client/server code and contains the `#[server]` functions. `src/server/` is server-only; `src/client/` is the UI.
- SeaORM/tokio/uuid/argon2 are only available for non-wasm targets. Do not import them from shared or client code.
- Dioxus is pinned to `=0.7.10`; the Dockerfile installs the matching Dioxus CLI.
- `src/server/elo.rs` implements the custom Pétanque Elo engine documented in `ELO_SYSTEM.md` (team dispersion, margin-of-victory, dynamic placement, individual weighting). Pure unit tests live alongside their modules (including `elo.rs`, `auth.rs`, `db.rs`, and `api/moderation.rs`) and run with `cargo test --no-default-features --features server`.
- `PUBLIC_ORIGIN` (comma-separated HTTP(S) origins, normalized with default ports) is loaded eagerly in `server/config.rs`: required in release builds, defaulting to `http://localhost:8080` in debug when unset (set `http://localhost:${APP_PORT}` when `APP_PORT != 8080`). `server_auth_guard` checks `Origin`/`Host` on state-changing `/api/*` requests before session/DB work; `X-Forwarded-*` headers are ignored and there is deliberately no app-level rate limiter (D7).
- Auth/session rules: transient DB errors never delete a session; self-service password changes revoke other sessions while keeping the current one; logout clears the cookie even if session deletion fails; passwords are capped at 128 characters before Argon2; admin resets issue a one-time 64-hex temporary password (`user_creds.must_change_password = true`), revoke all sessions, and `login` returns `LoginOutcome::PasswordChangeRequired` without session/cookie until `complete_password_change` atomically rotates the credential, clears the flag, revokes stale sessions, creates the normal session, and logs `password_changed`/`login`; accounts without a `user_creds` row cannot claim a password and require an admin reset.
- Server-function errors: shared `AppError` lives in `src/api/error.rs`; auth and moderation endpoints return `Result<T, AppError>` (remaining endpoints migrate in Phase 4). Server-only `DbErr`/reqwest conversions and sanitized logging live in `src/server/error.rs`; `db::db_err` and unmigrated server helpers still return `ServerFnError`, sanitized at migrated API boundaries.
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
- `cargo test --no-default-features --features server` runs the pure unit tests, subprocess startup tests in `tests/` (missing `DATABASE_URL` and unreachable DB run unconditionally; startup success and bootstrap failure are `TEST_DATABASE_URL`-gated), plus the `TEST_DATABASE_URL`-gated PostgreSQL smoke test; DB tests skip cleanly when it is unset and fail if `REQUIRE_DB_TESTS` is set without `TEST_DATABASE_URL` (CI DB job). Shared test-only helpers live in `src/server/test_support.rs` and use isolated schemas, never the global `DB` `OnceCell`; `tests/` startup tests spawn the binary against an isolated throwaway database and a temp cwd without `.env`.
- Unknown-email login calls the real Helloasso API. For local auth tests, seed users directly in PostgreSQL instead.

## Database

- `DATABASE_URL` must be a full `postgres://user:password@host:port/database` URL; it is required and validated at eager startup (no hardcoded fallback).
- Schema lives in `src/init.sql`; it is embedded with `include_str!` in `server/db.rs` and executed only when the `users` table is absent.
- There is no migration system: the database is created from scratch, and restarting the app does not replay `init.sql`. The legacy eager bootstrap still runs an idempotent additive `ALTER TABLE user_creds ADD COLUMN IF NOT EXISTS must_change_password BOOLEAN NOT NULL DEFAULT FALSE` on every startup until Phase 3's D1 baseline migration takes it over.
- Startup is eager and fail-fast: `src/main.rs::run_server_startup()` validates config and calls `db::init()` (connect, schema bootstrap) before building the router, exiting non-zero on failure. `server/db.rs::get()` is a non-lazy `Result` lookup that never triggers bootstrap or panics.
- Editing `src/init.sql` does **not** update an existing database. For dev, reset the Postgres volume (for example `docker compose down -v`).
- `games_lost` and `win_ratio` are PostgreSQL generated columns; `best_elo` is maintained by a trigger. Do not write those columns through SeaORM.
- Moderation adds `users.role` / `users.status` and the `activity_logs` / `audit_logs` tables. `UserRole` and `UserStatus` are shared enums mapped to text columns by SeaORM.
- `ADMIN_EMAILS` is a comma-separated list of emails parsed/validated once at startup (trimmed, lowercased, deduplicated) into runtime config; changes apply on the next restart. Empty comma entries are ignored; malformed entries fail eager startup (raw value not logged). It is a runtime admin override only: effective admin is `users.role == 'admin' || email in ADMIN_EMAILS`, never persisted to `users.role` at startup/login/user creation (promoting an env-only admin to `Admin` is a no-op and never writes the role). Removing an email revokes the override for subsequent requests without touching the DB; persisted `role = 'admin'` rows (including legacy rows promoted by the old sync) stay admin until manually demoted. While listed, moderation refuses to demote or sanction the email; once removed, that protection lifts and ordinary rules (including demotion and sanction) apply. Keep at least one persisted `role = 'admin'` row before removing env-only admins: an env-only admin can demote the last persisted admin, leaving no persisted admin after restart (manual DB recovery).
- Helloasso reads `HELLOASSO_CLIENT_ID`, `HELLOASSO_CLIENT_SECRET`, `HELLOASSO_SLUG`, and `HELLOASSO_FORM_SLUG` through fallible startup config (`server/config.rs`); missing/invalid values only log a startup warning (no secret values) and make unknown-email login return a user-safe 503, never panic. Both compose files forward all four variables, and `.env.example` lists the dev/prod variables.

## Frontend / CSS

- There is one global stylesheet: `assets/style/main.css`, imported once in `src/client/route.rs`.
- Do not add per-component `document::Stylesheet` imports or Tailwind. Tailwind was removed.
- The static landing page is separate: `public/landing.html` + `public/style.css`. The server reads `public/landing.html` relative to the working directory.
- Theming uses CSS custom properties with `color-scheme` + `light-dark()` on `:root` (`data-theme` = `light` / `dark` / `system` on `<html>`). Theme state and `localStorage` (`leaderboule-theme`) live in `src/client/theme.rs`; inline scripts in `index.html` and `public/landing.html` set `data-theme` before first paint. Keep the `theme-color` hex values in `src/client/theme.rs` and both scripts in sync with `--color-bg`.
- Icons are inline SVG components in `src/client/components/icons.rs` using `currentColor` (the SVG files in `assets/icons/` have hardcoded white/light colors and disappear on light backgrounds when loaded via `<img>`).
- `src_txt/` is generated by `./cp_mv.sh`, gitignored, and must not be edited.

## Build / deploy gotchas

- The release profile must keep `strip = "debuginfo"`. `strip = true` breaks `dx bundle`/wasm-bindgen on the current toolchain.
- The Dockerfile deliberately builds a dummy app to cache dependencies, then deletes **all** `leaderboule*` artifacts and `target/dx` before the real build. Do not simplify steps 9-12 or remove the final `grep` assertions; otherwise the dummy app can be shipped.
- `podman-compose up --build` does not recreate a container when only the image changes. Use `podman-compose up --build --force-recreate`, or `podman-compose down` then `up --build`. Check `podman ps` if the served asset still looks old.
- `compose-infra.yaml` is the production/Traefik path: it pulls the CI-built `latest` image, needs the external `traefik-network`, and expects `HOST`, `POSTGRES_*`, and Helloasso env vars.
- CI runs a `test` stage on merge requests and the default branch (`cargo check`, wasm check, `cargo clippy`, `cargo fmt --all -- --check`, server tests, `dx check --web`) plus a PostgreSQL 17 service-container DB test job; only the default branch builds/pushes the Docker image.
