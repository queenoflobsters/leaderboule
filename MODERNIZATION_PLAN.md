# Leaderboule Modernization Roadmap


**Priority legend:** P0 = prevents outage/data/security incident; P1 = high-leverage security/reliability fix; P2 = important maintainability/performance/UX; P3 = polish.

---

## 1. Executive Summary

**Verdict: do not rewrite and do not split the crate.** At ~8k LOC, the single-crate Dioxus fullstack architecture is appropriate and already has good boundaries. The real leverage is not structural; it is in request-reachable panic paths, auth/session edge cases, concurrency correctness, database lifecycle, and missing pre-merge guardrails.

### Where the codebase is strong

- **Clean server/wasm separation:** `src/api/` is shared, `src/server/` is server-only, and server-only dependencies are target-gated (`src/main.rs:14-21`, `Cargo.toml:14-36`).
- **Elo engine is isolated and documented:** pure math with 13 deterministic tests (`src/server/elo.rs:328-486`); no reason to touch the algorithm.
- **Schema has strong invariants:** CHECK constraints, generated `games_lost`/`win_ratio`, and `best_elo` trigger (`src/init.sql:16-45`, `src/init.sql:55-66`).
- **Good data-access fundamentals:** parameterized SQL, batch participant loading to avoid N+1 (`src/server/db.rs:481-487`, `src/server/moderation.rs:1150-1156`), moderation actions and audit entries share transactions (`src/server/audit.rs:13-41`).
- **Auth basics are sound:** `HttpOnly; Secure; SameSite=Lax` cookie (`src/server/auth.rs:176`), Argon2 in `spawn_blocking` (`src/server/auth.rs:528-575`), session revalidation against DB on each request (`src/server/auth.rs:103-138`), and defense-in-depth admin checks (`src/api/moderation.rs:152-278`, `src/server/auth.rs:247-261`).
- **Build constraints are deliberate and should stay:** pinned Dioxus/CLI, `strip = "debuginfo"`, Docker dummy-build cleanup and grep assertions (`Cargo.toml:10,49-51`, `Dockerfile:13,48-72`).

### Where real leverage exists

1. **Request-reachable panics/abort:** Helloasso env vars use `unwrap()` (`src/server/helloasso.rs:25-32`), reachable from unauthenticated unknown-email login (`src/api/auth.rs:32-34`) while release uses `panic = "abort"` (`Cargo.toml:48`); dev compose omits the two slugs (`docker-compose.yml:32-34`). Lazy DB bootstrap also uses `expect()` (`src/server/db.rs:46-74`, `src/server/db.rs:81-115`).
2. **Auth/session correctness:** password reset creates a takeover window where any password claims the account (`src/api/auth.rs:55-84`, `src/server/moderation.rs:432-442`); password change does not revoke sessions (`src/server/auth.rs:610-648`); transient DB errors delete sessions (`src/server/auth.rs:103-130`); removing an email from `ADMIN_EMAILS` never revokes DB admin role (`src/server/access.rs:46-48`, `src/server/access.rs:88-118`); session tokens and PII are logged at debug level (`src/server/auth.rs:161,187-190,233-236,345,362,390`; `src/server/helloasso.rs:90-92`).
3. **Concurrency and lifecycle gaps:** `register_game` checks cooldown/reads Elo outside its transaction (`src/server/db.rs:296-342`); game edit/delete do not lock the game row and lock users nondeterministically (`src/server/moderation.rs:820-852`, `src/server/moderation.rs:977-1007`); `update_stats` can overwrite concurrent increments (`src/server/moderation.rs:293-326`); there is no migration/version table (`src/server/db.rs:76-115`); pool timeouts are minimal (`src/server/db.rs:52-57`).
4. **No real CI safety net:** CI only builds/pushes on the default branch and runs no checks, clippy, tests, wasm check, or DB tests (`.gitlab-ci.yml:8-29`). Only 15 unit tests exist, and `cargo fmt --all` is not clean (`AGENTS.md:35-36`).
5. **Concrete frontend bugs:** theme effect re-registers listeners and leaks them (`src/client/route.rs:94-96`, `src/client/theme.rs:78-112`); `Account` writes a signal during render (`src/client/account.rs:29-44`); 404 page runs a 20 Hz unbounded re-render loop (`src/client/page_not_found.rs:5-18`); pinch zoom is disabled (`index.html:8`); player search results are keyboard-inaccessible `div`s (`src/client/components/team_entry.rs:226-235`).
6. **Deploy drift/hardening:** unpinned `curl | bash` install (`Dockerfile:24`), mutable base images (`Dockerfile:10,79`), production deploys mutable `:latest` (`compose-infra.yaml:6-7`), and no security headers (`src/main.rs:50-53`).
7. **UI duplication and moderation navigation:** `GameCard` (`src/client/history.rs:60-114`) and `GameAdminCard` (`src/client/moderation.rs:961-1052`) duplicate game/player visuals while carrying different page logic; stat blocks, user badges, search inputs/debounce, feedback messages, filter/confirm controls, headers and navbar links are also re-implemented across pages (detailed in Phase 5b). `/moderation` currently renders the user list and the moderation audit history together (`src/client/moderation.rs:63-174`, routes `src/client/route.rs:37-44`) instead of serving as a router hub with distinct User List, Game editor and History destinations.

---

## 2. Architectural Decisions

### D1. Schema lifecycle: versioned migrations for existing production data (LOCKED)

- **Current:** `init.sql` runs only when `users` is absent; there is no version table or checksum (`src/server/db.rs:76-115`, `AGENTS.md:42-45`).
- **Decision (LOCKED) single-crate versioned SQL migrations, with production data preserved.**
  - Move the current schema from `src/init.sql` into `migrations/0001_baseline.sql` as the baseline and add a server-only `src/server/migrations.rs` that embeds ordered `migrations/*.sql` files (`include_str!`) and is invoked during eager fail-fast startup before the server serves requests (D2).
  - No separate migration crate/workspace, and `db.rs` no longer executes `init.sql` directly.
  - Track applied migrations in `schema_migrations (version PRIMARY KEY, name, checksum, applied_at)` using stable SHA-256 checksums via `sha2` (added to `Cargo.toml`).
  - Wrap the migration run in a PostgreSQL session advisory lock so concurrent instances cannot migrate twice.
  - Apply each pending migration in its own transaction.
  - Validate checksums of already-applied files, and abort on drift.
  - Existing production DB: on first D1 run, when `schema_migrations` is absent/empty and `users` exists, in the baseline-marking transaction first execute `ALTER TABLE user_creds ADD COLUMN IF NOT EXISTS must_change_password BOOLEAN NOT NULL DEFAULT FALSE` (idempotent no-op post-Phase-2) before full baseline verification and before marking `0001` applied, then verify the expected baseline schema (core tables/columns, generated columns and `users_sync_best_elo` trigger per `migrations/0001_baseline.sql`), then mark `0001_baseline` as applied **without replaying its DDL**, so pre-Phase-2 and post-Phase-2 production DBs both converge to `0001_baseline.sql`.
  - Abort with a clear operator message if verification fails, and never reset/wipe/recreate the database.
  - Fresh DB: apply `0001_baseline` transactionally, record it, then apply pending migrations (`0002+`).
  - Every later schema change is a new additive forward migration.
  - Never edit an applied migration file.
  - Take and verify a production backup before the first migration deployment.
  - Migration failures (baseline verification, checksum mismatch, the defensive D6 duplicate-email guard, or SQL error) fail the migration/DB initialization with a clear error and log the failing version/cause.
  - Eager startup then exits non-zero before serving (D2).

### D2. Database initialization: eager fail-fast startup (LOCKED)

- **Current:** lazy `OnceCell`; first DB access connects and bootstraps with `expect()` (`src/server/db.rs:30,46-74`).
- **Decision (LOCKED) — eager fail-fast startup.**
  - In the server startup path (`src/main.rs`), before the server serves any request, validate required configuration (`DATABASE_URL`, etc.), initialize the connection pool via `db::init()`, run the D1 migration module, and perform any remaining bootstrap currently hidden in `db::get()` (`ADMIN_EMAILS` startup parsing/override semantics are governed by D5). `DATABASE_URL` remains strict eager fail-fast. Missing/invalid Helloasso env vars do NOT block startup: log a clear startup warning (no secret values) and fail cleanly with a user-safe HTTP 503 `ServerFnError` (mapped to `AppError::ServiceUnavailable` in the Phase 2 AppError sub-phase) / login error only when unknown-email login is attempted (never panic).
  - Any DB/config failure—missing/invalid required DB config, connection or checkout timeout, migration/baseline/checksum error, or bootstrap error—logs a clear operator message without secrets/PII and exits the process with a non-zero status immediately before the router serves traffic. Eager init runs before returning the router via an explicit `async fn run_server_startup() -> Result<(), ...>` invoked in a tokio runtime from the `dioxus::serve` callback wrapper; on `Err` the wrapper logs the sanitized cause and calls `std::process::exit(1)` (never returns `Err` to Dioxus's `.unwrap()` and never panics).
  - There is no lazy first-request initialization and no in-process retry loop, relying instead on the container restart policy and Compose DB healthcheck (`docker-compose.yml:38-40`).
  - `db::init()` connects, migrates/bootstraps, and sets the `DB` `OnceCell`; `db::get()` is a non-lazy `Result` lookup that never panics (`expect`/`unwrap` removed from initialization and request paths) and never triggers initialization.
  - Calling it before successful startup or after failed initialization returns a clear internal error rather than triggering lazy bootstrap; `session::get_from_db` and `audit::log_activity_best_effort` handle `db::get()` `Err` with safe `None`/warn-log fallback (startup guarantees init succeeded before serving).
  - Startup is idempotent because D1 migrations are versioned/checksummed.
  - Later restarts verify the schema and skip already-applied migrations.
  - Tests must cover startup success and non-zero exit paths via subprocess integration tests in `tests/` (spawning the binary with cwd in a temp directory without `.env` or with a controlled `dotenv` override, an isolated `PORT`, and DB-down exercised via an unused loopback port override).
  - Readiness/health endpoints (Phase 6) report ready only after initialization completed.

### D3. Error handling: shared typed `AppError` across server and client (LOCKED)

- **Current:** outer `ServerFnError` plus inner `Result<_, String>`; raw `DbErr`/Argon2/reqwest strings reach clients (`src/server/db.rs:118-120`, `src/server/auth.rs:568-569`, `src/server/helloasso.rs:85-88`); server-function HTTP endpoints are internal-only (this UI is the sole consumer), so the wire contract can change without compatibility shims.
- **Decision (LOCKED) — one shared typed `AppError` for the entire client/server boundary, implemented on both server and client.**
  - Define `AppError` once in shared `src/api/error.rs` (no SeaORM/tokio/reqwest/server-only imports; `Debug + Clone + PartialEq + Eq + Serialize + Deserialize`, `Display`, `From<ServerFnError>`, `impl dioxus::fullstack::AsStatusCode for AppError` (`as_status_code(&self) -> dioxus::fullstack::StatusCode`)) with a small closed set of variants:
    - `Validation { field: Option<String>, message: String }` (400)
    - `InvalidCredentials { message: String }` (401)
    - `Unauthenticated` (401)
    - `Forbidden { message: String }` (403)
    - `NotFound { message: String }` (404)
    - `Conflict { message: String }` (409)
    - `RateLimited { retry_after_secs: Option<u64> }` (429)
    - `ServiceUnavailable { message: String }` (503 for upstream failures such as Helloasso)
    - `Network` (client-only transport/stream failure)
    - `Internal` (500, generic message with no source details)
  - Every `#[server]` function returns `Result<T, AppError>` directly—no nested `Result<Result<T, String>, ServerFnError>` and no `ServerFnError` in API signatures.
  - Dioxus 0.7 typed server-function errors serialize `AppError` in the HTTP error body as `ErrorPayload { code, message: err.to_string(), data: Some(err) }`; the client parses non-2xx bodies into `ServerFnError::ServerError { code, message, details: err.data }` so `ErrorPayload.data` arrives as `ServerFnError::details` and is deserialized back to `AppError` by Dioxus.
  - Framework/transport failures convert through `From<ServerFnError>`: `Request(_)`/`StreamError` → `Network`; `ServerError { code: 401, details: None, .. }` → `Unauthenticated` (`InvalidCredentials` is only constructed explicitly); `ServerError { code: 403, details: None, .. }`/`ServerError { code: 404, details: None, .. }` → fixed canonical French `Forbidden`/`NotFound` message (never copy the framework `message`); `ServerError { code: 429, .. }` → `RateLimited { retry_after_secs: None }`; `details` present are already deserialized to `AppError` by Dioxus; remaining framework/deserialization errors → `Internal`.
  - Expected domain failures return the matching variant directly.
  - Infrastructure failures are logged server-side with structured operation context and source details (no secrets/PII) and converted in server-only `src/server/error.rs` (`From<DbErr>`, `From<reqwest::Error>`, Argon2/serialization/configuration conversions) to `Internal` or `ServiceUnavailable`.
  - Raw `DbErr`/reqwest/Argon2/SQLSTATE/schema/path text must never enter `AppError` or an HTTP response.
  - Client code consumes `Result<T, AppError>` everywhere, uses `AppError::Display`/shared helpers for canonical French copy through the shared `Feedback`/`StatusMessage` component (Phase 5), and maps variants to UI behavior:
    - `Validation` inline/field errors
    - `InvalidCredentials` login message
    - `Unauthenticated` redirect/login flow
    - `Forbidden` access-denied/404 for moderation
    - `RateLimited` wait/retry hint
    - `Network`/`ServiceUnavailable` retry-friendly banner
    - `Internal` generic apology without internals
  - Remove raw `SERVER ERROR >` / `Oulah... Erreur` displays.
  - Client-side validation may stay for UX but server-side `AppError` remains authoritative.
  - Because no external consumers exist, server and wasm contract switches land atomically.
  - Tests must cover `AppError` serde round-trip, status/`From<ServerFnError>` mapping, server conversion logging/redaction, and client rendering, with `src/api/error.rs` staying server-dependency-free.

### D4. Password reset and forced password change (LOCKED)

- **Current:** reset deletes credentials; the next login with that email accepts any supplied password and makes it the new one (`src/api/auth.rs:55-84`, `src/server/moderation.rs:432-442`). First login also trusts Helloasso email matching without mailbox proof (`src/api/auth.rs:32-53`, `src/server/auth.rs:358-385`).
- **Decision (LOCKED) — admin-issued temporary password with forced first-login rotation; email verification is not implemented.**
  - **Admin reset:** when an admin resets a password, the server generates a random, high-entropy temporary password, stores only its Argon2 hash in `user_creds` with a persisted forced-change marker (replacing any existing hash or inserting the missing `user_creds` row), revokes all of the target user's sessions, and records the `reset_password` audit entry without the secret. The plaintext temporary password is returned exactly once in the reset response to the acting admin for out-of-band handoff; the moderation UI displays/copies it once, and it is never stored in plaintext, logged, audited, or shown again. A self-reset follows the same rule: the moderation UI holds a blocking modal with the temporary password, then navigates to `Route::Login` on acknowledgment (sessions already revoked server-side).
  - **First login with a temporary password:** the temporary password never grants normal application access and never creates a normal session. Login returns a distinct password-change-required outcome; the login UI prompts the user to choose a new definitive password (with confirmation). A dedicated server function re-verifies the temporary credential, validates the new password, replaces the temporary hash with the definitive Argon2 hash, clears the forced-change marker, revokes stale sessions, and only then creates the normal session. The temporary password is a one-time credential for this rotation flow only: it cannot be used for normal access and stops working once the definitive password is set or a newer admin reset replaces it. If the user closes/reloads before completing the change, they can log in again with the temporary password to resume the prompt.
  - **No passwordless self-claim:** remove the current "account has no credentials, so the next supplied password wins" path (`UserAuthTry::NonexistentCredentials`). Accounts without a `user_creds` row, including accounts left locked by the old reset behavior, cannot log in or create a password themselves; an admin reset is the only recovery path. The moderation inspector shows that the account has no password / needs a reset.
  - **Email verification is explicitly out of scope:** do not add mailbox proof, verification tokens, a mailer, or self-service email reset. First-login Helloasso membership/email matching keeps its current behavior, and the residual risk that a Helloasso email match is not mailbox proof is accepted and documented instead of being mitigated with email verification; the existing admin-mediated forgot-password contact flow remains the recovery path.
  - **Implementation implications:** this needs a persisted `must_change_password` (or equivalent temporary-credential) flag on `user_creds`, an additive schema change before the D1 migration module is introduced in Phase 3 (captured in the Phase 3 baseline), updated `user_cred` entity/API/UI types, one-time reset response plumbing, a forced-rotation login outcome and completion endpoint, and automated tests for the full reset/rotation lifecycle. Because the temporary password is high-entropy and returned only to an authenticated admin, no email infrastructure, new secrets config, or compatibility shim for external clients is needed; server and wasm switch together. Per D7 no rate limiting is added on the temporary-password verification/completion path, so it shares the accepted unthrottled-auth risk while retaining the high-entropy one-time credential and password maximum-length bound. The additive flag defaults to `false`, so rolling back code leaves existing credentials usable and the column harmless.

### D5. `ADMIN_EMAILS` override and removal semantics (LOCKED)

- **Current:** env admins are synced into `role = 'admin'`, but sync only promotes/reactivates; removing an email from the env leaves the persisted admin role (`src/server/access.rs:46-48,88-118`, `src/server/db.rs:65-69`).
- **Decision (LOCKED) — `ADMIN_EMAILS` is a runtime override only; env admins are never persisted into `users.role`.**
  - **Effective role model:** persisted `users.role` remains the source of truth for DB-granted admin; `ADMIN_EMAILS` adds an independent runtime admin override. Effective admin is `users.role == admin || email in ADMIN_EMAILS`, computed on every request/access check (`access::is_admin` and middleware/UI helpers) rather than by writing `users.role`. At container startup (eager fail-fast config load), read, trim/lowercase, deduplicate, and validate `ADMIN_EMAILS` into runtime config; env changes take effect on the next container restart. Listed emails get the admin role effectively while listed, without a startup/login/new-user DB write (`create_user_record_in_db` stores `role = 'user'` even for env emails; `sync_env_admins`/`ensure_env_admin_role` role mutations are removed). Remove the startup `sync_env_admins` DB call and the per-request/login `ensure_env_admin_role` rewrite path; all callers use the read-only effective role computation.
  - **Removal semantics:** removing an email from `ADMIN_EMAILS` and restarting revokes the env-granted admin immediately for subsequent requests (no schema migration or session purge needed because access is re-evaluated per request). Removal only revokes the override and does not delete the user or rewrite `users.role`: a user whose only admin source was the env override loses admin access, while a user with persisted `role = 'admin'` (manual promotion or legacy sync) remains in the admin list/DB as admin until explicitly demoted.
  - **Protection is tied to env membership:** while an email is listed in `ADMIN_EMAILS`, keep the existing protection against demotion and sanctioning in moderation (`set_role`, `apply_sanction`, UI role controls). Once the email is removed from the env, that env-admin protection is gone and ordinary moderation rules apply: an admin with persisted `role = 'admin'` can be demoted by another admin (and then sanctioned under existing rules), while an env-only admin is already a regular `user` after the override ends. The self-demotion guard remains.
  - **Legacy rows / no automatic reconciliation:** rows promoted to `role = 'admin'` by the old `sync_env_admins` path are indistinguishable from manually promoted admins. Do not auto-demote them on upgrade; treat existing `role = 'admin'` rows as persisted admin grants that can be manually demoted if desired (they simply lose env protection when no longer listed). Document this historical artifact and the restart-to-apply env semantics; no `users` schema change is required.
  - **Implementation impact:** update `src/server/access.rs` config parsing/effective-role helpers and protection checks, remove/make read-only `sync_env_admins` and `ensure_env_admin_role`, remove DB writes in `src/server/db.rs`, session/login/admin-entry call sites in `src/server/auth.rs`/`access.rs`, new-user role creation in `src/server/auth.rs`, effective role display/UI guards (`src/api/db.rs`, `src/api/moderation.rs`, `src/client/moderation.rs`), and tests for startup parsing, effective role with/without env override, removal behavior, persisted-vs-env admin distinction, and protection lifting. No compatibility shim or data migration is needed.

### D6. Email case normalization (LOCKED)

- **Current:** DB lookup/uniqueness and Helloasso matching are case-sensitive, while `ADMIN_EMAILS` is case-insensitive (`src/server/db.rs:131-137`, `src/init.sql:30`, `src/server/helloasso.rs:225-227`, `src/server/access.rs:40-43`).
- **Decision (LOCKED) — trim/lowercase emails at the boundaries, store canonical lowercase emails, and enforce case-insensitive uniqueness with a unique index on `lower(email)`. Legacy data is confirmed to contain no case-variant duplicates.**
  - **Canonical helper and boundaries:** add one shared pure `normalize_email` helper (trim surrounding whitespace + lowercase) and use it at every email entry/lookup/comparison boundary instead of duplicating ad hoc `trim().to_lowercase()` calls. Normalize server-side before validation, logging, DB lookup/insert/update, Helloasso requests/comparisons, and `ADMIN_EMAILS` matching; the client may mirror trimming/lowercasing for UX but the server remains authoritative. `users.email` stores only this canonical form. Existing format/uniqueness constraints and the current lack of an email-editing endpoint are unchanged; any future email change path must normalize before writing.
  - **Migration (`migrations/0002_integrity_and_indexes.sql`):** handle legacy data in the same post-baseline migration that adds the index so existing production DBs (baseline-marked at `0001_baseline`) receive it too: run a defensive preflight for `lower(btrim(email))` collisions and abort with a clear report if unexpected duplicates appear (never silently merge/delete accounts; legacy data is confirmed duplicate-free, so this is an expected no-op), then `UPDATE users SET email = lower(btrim(email)) WHERE email <> lower(btrim(email))` and create `CREATE UNIQUE INDEX users_email_lower_unique_idx ON users (lower(email))`. Updating values in place preserves user IDs, sessions, game/audit foreign keys and `member_since`; keep the existing `users_email_unique` constraint as harmless exact-value defense-in-depth. Fresh DBs apply `0001_baseline` then `0002`; existing DBs run `0002` before serving via the D1/D2 startup path.
  - **Lookup and Helloasso behavior:** `db::get_user_by_email` normalizes its argument before matching the canonical stored email (`email = normalized`, index-friendly); account creation and Helloasso login use the same normalizer. Normalize the email sent to Helloasso `get_adherent`, and make `aggregate_payers` compare the requested email with `normalize_email(payer_email)` (returning/storing the canonical email) so Helloasso casing cannot create duplicates or reject matching members. `ADMIN_EMAILS` startup parsing (D5) keeps normalized entries and `is_env_admin` compares via the shared helper. Moderation search keeps `ILIKE` (already case-insensitive) but displays canonical emails.
  - **Implications / rollback:** this closes case-variant duplicate accounts and login misses without changing account identity or schema shape beyond an additive unique index; all existing users continue logging in with their email in any casing/spacing and sessions remain valid. Rolling back application code leaves normalized data and the functional index harmless, though the old case-sensitive lookup would again miss mixed-case input until the fixed build is restored. No email-verification/mailer work or data merge is involved (D4).
  - **Tests:** pure tests for `normalize_email` idempotence/trim/case folding; DB tests proving `0002` normalizes legacy mixed-case rows in place preserving IDs/relations, the defensive duplicate guard reports and aborts without deleting/merging, the unique `lower(email)` index rejects case-variant duplicates even via direct SQL, login succeeds with uppercase/padded email input, Helloasso matching is case-insensitive via pure unit tests on `aggregate_payers`/`HelloassoResponse` with zero network/Helloasso calls, and env-admin matching works with normalized config.

### D7. Rate limiting, CSRF/Origin checks, and proxy topology (LOCKED)

- **Current:** no rate limiting on login/password operations; no Origin/Host validation beyond `SameSite=Lax` (`src/server/auth.rs:176,221-284`); Argon2 and Helloasso calls are reachable unauthenticated (`src/server/auth.rs:545-576`, `src/server/helloasso.rs:104`).
- **Decision (LOCKED) — no application-level or in-repo rate limiting; single-instance deployment behind Traefik; keep Origin/Host validation on state-changing `/api/*` requests.**
  - **No rate limiting:** do not add an app-level per-IP/per-account limiter, lockout/backoff counters, rate-limit state, or an in-repo Traefik rate-limit configuration. No `src/server/rate_limit.rs`, no rate-limit env/config, and no endpoint emits `AppError::RateLimited`; the D3 `RateLimited` variant remains only for generic framework/upstream 429 mapping (Phase 4 client handling stays for that case) and nothing in this plan relies on it. Login, password change, admin reset/forced first-login rotation, username change, and unauthenticated Helloasso calls remain unthrottled by design. This is an accepted residual security risk for the current single-instance deployment: credential stuffing/brute force and Argon2/Helloasso resource consumption are not mitigated by throttling; document that acceptance explicitly (documented in Phase 2, finalized in Phase 6b). Compensating controls kept in scope: Argon2 in `spawn_blocking` (`src/server/auth.rs:528-575`), password minimum plus the new maximum bound before hashing, D4 high-entropy one-time temporary passwords/forced rotation, D5 admin override, and D6 canonical email. If abuse later becomes concrete, operators can add edge/Traefik rate limiting outside this repository/plan without schema or app-contract changes.
  - **Single-instance proxy topology:** the server runs as one container/replica behind Traefik terminating TLS (`compose-infra.yaml`). Because there is no rate limiter or client-IP-based authorization, no shared limiter state, sticky sessions, or multi-replica coordination is added. Do not trust arbitrary `X-Forwarded-For`/`X-Forwarded-Host`/`X-Forwarded-Proto` headers for security decisions; rely on the public `Host`/`Origin` preserved by Traefik and an explicit configured public origin rather than forwarded headers. If a trusted-proxy/client-IP feature is ever needed, it must be introduced with an explicit trusted-proxy config then; it is not part of this plan.
  - **CSRF/Origin/Host validation (kept):** middleware rejects state-changing requests (`POST`/`PUT`/`PATCH`/`DELETE`) to `/api/*`—including login/logout, password/forced-rotation changes, username changes, and all moderation mutations—with 403 before handlers run when `Origin` is missing/mismatched or `Host` does not match the configured expected host. `PUBLIC_ORIGIN` is required and startup-fail-fast in release/production unless an explicit non-default config is provided; in local debug/dev (`dx serve`) it defaults to `http://localhost:8080` only when unset (and must be set to `http://localhost:${APP_PORT}` when `APP_PORT != 8080`). Load it through the D2 eager config in `src/server/config.rs` (e.g. `https://${HOST}` in production; optionally comma-separated allowed origins), validate it at startup, and keep `SameSite=Lax` cookie protection; do not add CORS headers. Parse each comma-separated entry to normalized `(scheme, host, effective_port)`; a state-changing `/api/*` request passes iff `Origin` parses to an allowed `(scheme, host, port)` tuple AND `Host` header resolves to the same allowed host:port authority (default ports 80/443 normalized); reject on missing/unparseable/mismatched values before DB lookups. `GET`/static/asset requests keep working unchanged.
  - **Password maximum length:** as an input-bound defense that does not depend on rate limiting, enforce a maximum password length (for example 128 characters) inside pure `verify_password_validity` before Argon2 on account creation, self-service password change, and D4 temporary-password completion (D4 temporary-password completion inherits the same validator; minimum remains 8 until Phase 4 centralizes the shared validator), returning a validation error without hashing oversized inputs.
  - **Implementation/tests:** factor pure `check_origin_host(method, headers, origin_config)` and place it **first** in `server_auth_guard` before DB/session/moderation work so Origin 403 is not masked by moderation 403 and tests need no DB/`Next`; config parsing tests for `PUBLIC_ORIGIN`/allowed origins (release/prod fail-fast when unset, local debug/dev default only when unset, normalized `(scheme, host, effective_port)` allowlist and default-port normalization) and `Host` authority equality; middleware helper tests for valid same-origin state-changing `/api/*`, missing/mismatched `Origin` 403, mismatched `Host` 403, unaffected GET/static requests, and ignored `X-Forwarded-*` headers; password max-length boundary tests via pure `verify_password_validity` returning `Err` before the `create_hash` call site (no timing assertion); add pure unit tests on `aggregate_payers`/`HelloassoResponse` for D6 casing with zero network/Helloasso calls; document the accepted unthrottled login/Helloasso risk and single-instance Traefik topology in `README.md` security/operations notes (documented in Phase 2, finalized in Phase 6b). No rate-limit tests or `rate_limit.rs` placeholder remain. (If any direct crate or `tower` is nonetheless used, add `Cargo.toml`/`Cargo.lock` to Phase 2 `Files touched`.)

### D8. Test strategy and formatting baseline (LOCKED)

- **Current:** only pure unit tests run (15 total) with no DB integration harness; `cargo fmt --all` is not clean (`AGENTS.md:35-36`) and CI runs no checks (`.gitlab-ci.yml:8-29`).
- **Decision (LOCKED) — pure unit tests always, DB-backed tests in CI against an ephemeral `postgres:17-alpine` service container gated by `TEST_DATABASE_URL`, and one isolated mechanical formatting commit followed by an enforced `cargo fmt --all -- --check` gate.**
  - **Test split:** pure unit/characterization tests (Elo, validators, config parsing, serde/conversion, etc.) run everywhere with no services. Migration, constraint, query and concurrency tests (D1, D4, D6 and later DB work) require real PostgreSQL, are gated by `TEST_DATABASE_URL` (skipped locally when unset so pure checks stay runnable), and run in the dedicated GitLab CI DB job on a service-container-capable runner (verified by the Phase 0 smoke test before requiring the job). Because `Cargo.toml` is a binary-only crate (only `src/main.rs`, no `src/lib.rs`), integration tests in `tests/` cannot import `src/server/*`: DB tests calling internal functions live as `#[cfg(test)]` unit tests inside `src/` via `src/server/test_support.rs` (`#[cfg(test)] mod test_support;` in `src/server/mod.rs`), while `tests/` is reserved for Phase 1 subprocess startup tests that only spawn `env!("CARGO_BIN_EXE_leaderboule")`.
  - **CI Postgres service:** the job declares an ephemeral `postgres:17-alpine` service container (same major version as dev/prod), passes job-local test DB credentials/URL through `TEST_DATABASE_URL`, waits for PostgreSQL readiness, and runs server-feature tests against that disposable service; it never targets a shared, dev or production database. `TEST_DATABASE_URL` points to an existing admin/base database; the test harness uses it to create an isolated ephemeral database per test or test module (or schemas with a per-test `search_path` set on every connection in the test pool) using the production D1 migration runner, so PostgreSQL-specific behavior (generated columns, triggers, unique indexes, advisory/row locks, transactions) is exercised and tests can run deterministically; the service is discarded when the job ends. The CI DB job must fail (not silently pass) if DB tests are skipped because `TEST_DATABASE_URL` is missing or the harness did not execute any DB test.
  - **Job rollout:** Phase 0 adds a `TEST_DATABASE_URL`-gated `SELECT 1` SeaORM connectivity smoke test (plain connection, no D1 runner), plus the reusable service-container job skeleton/wiring to the MR + default test stage with `TEST_DATABASE_URL` gating; feature DB integration tests run under `TEST_DATABASE_URL` as their code lands (Phase 1 bootstrap failure, Phase 2 D4/D5, Phase 3 D1/D6/concurrency). The D1 migration runner isolation described above applies once D1 lands; pre-3a DB tests use isolated databases/schemas. Local DB testing uses an explicit `TEST_DATABASE_URL` (for example the dev Postgres or a local container), while pure unit tests remain service-free.
  - **Formatting baseline:** before logic changes in Phase 0, land exactly one mechanical `cargo fmt --all` commit containing formatting only (no behavior/dependency changes), record its full commit hash in `.git-blame-ignore-revs` (committed once the hash exists so `git blame`/reviewers can ignore the noise), and enable `cargo fmt --all -- --check` in CI and the local verification checklist. After that baseline, all Rust code is expected to be rustfmt-clean; the old touched-files-only convention ends and `AGENTS.md` formatting guidance is updated accordingly.
  - **Implications / rollback:** the formatting commit is isolated and revertible/ignorable via `.git-blame-ignore-revs`; formatting diffs stay out of later logic commits and CI rejects unformatted code. DB CI adds job time but no persistent infrastructure and forces tests to stay isolated and repeatable; future schema changes must keep DB tests and migrations compatible with the service container. `TEST_DATABASE_URL` remains optional for unit-only work outside CI, while CI always supplies it so the DB lane cannot rot.

### D9. Production image pinning (LOCKED)

- **Current:** CI pushes `:$CI_COMMIT_SHORT_SHA` and `:latest` (`.gitlab-ci.yml:25-26`), but production pulls `:latest` with `pull_policy: always` (`compose-infra.yaml:6-7`).
- **Decision (LOCKED) — production deploys the immutable `$CI_COMMIT_SHORT_SHA` image tag through the required `IMAGE_TAG` variable, which the deployment workflow updates after a successful default-branch build; `:latest` remains a convenience alias only and is never deployed to production.**
  - **CI image tags:** keep pushing `$CI_REGISTRY_IMAGE:$CI_COMMIT_SHORT_SHA` (the immutable deploy/rollback identifier) and `$CI_REGISTRY_IMAGE:latest` on the default branch as today; `latest` merely tracks the newest default-branch build. Never overwrite/retag an existing SHA tag, and retain known-good SHA tags in the registry so deploy/rollback references remain pullable.
  - **Production compose:** `compose-infra.yaml` references the image as `registry.gitlab.com/sia-insa-lyon/va/petanque-insa-club:${IMAGE_TAG:?...}` (required-variable syntax) with no `:latest` reference or implicit fallback. Missing/empty `IMAGE_TAG` must fail `docker compose`/`podman-compose` config/deploy immediately rather than pulling `latest`; validate that `IMAGE_TAG` is a commit SHA (not `latest`). Keep `pull_policy: always` so each deploy/rollback pulls the pinned tag from the registry.
  - **Deployment workflow:** the deployment workflow can update the image-tag variable, so after the default-branch pipeline successfully publishes the new SHA tag it sets `IMAGE_TAG` (the deployment environment/variable used by `compose-infra.yaml`) to that exact `$CI_COMMIT_SHORT_SHA` and recreates the app container. Production advances only when the variable is updated; merely pushing a new image or moving `latest` never changes production. The first rollout under this scheme must explicitly set `IMAGE_TAG` to a verified published SHA (or the migrated current release SHA).
  - **Rollback:** set `IMAGE_TAG` back to the previous known-good SHA variable value and redeploy/recreate the container; no rebuild, registry retag or code change is needed, and rollback is deterministic because the tag is immutable.
  - **Implications / rollback:** production is pinned per deployment and cannot drift with `latest`, at the cost of one explicit variable-update step in the deployment workflow after CI succeeds; missing configuration fails fast. `latest` remains useful for manual/dev pulls and CI mirrors but is not a production input. Dev `docker-compose.yml` local builds are unaffected. Reverting this decision would require restoring the `:latest` compose reference and deployment behavior, so keep the required `IMAGE_TAG` variable documented and set in every environment.


---

## 3. Explicit Non-Goals

- **No multi-crate workspace, no framework swap.** Stay on single-crate Dioxus 0.7.10, Axum, SeaORM 2, PostgreSQL 17.
- **No Elo math changes.** Constants, formulas, and documented behavior in `ELO_SYSTEM.md` stay; only move types and add characterization tests.
- **No generic repository/DI abstraction.** Split by domain with plain functions and `&impl ConnectionTrait` where useful; do not add trait-per-table repositories.
- **No destructive schema rewrite.** Migrations are additive; no data loss; no dropping audit/history data.
- **No new auth provider, SSO migration, or email-verification infrastructure.** Stay on email/password accounts; first-login Helloasso email matching remains as documented in D4, with no mailbox proof or self-service email reset.
- **No i18n framework.** Fix French copy inconsistencies directly.
- **No K8s/platform migration, multi-region scaling, or multi-arch builds** unless a concrete requirement appears.
- **No weakening of build safety:** keep Docker steps 9–12, final grep assertions, `strip = "debuginfo"`, and the Dioxus/CLI pin.

---

## 4. Phased Execution Roadmap

**Sequencing rule:** each phase lands as small commits with all checks green; do not mix mechanical formatting with logic. Each phase should be independently revertible. Each phase updates the `AGENTS.md`/`README.md` lines its changes invalidate in the same phase commit; 6b does final sync.

| Phase | Focus | Risk | Rollback |
|---|---|---|---|
| 0 | Safety net, CI checks, DB test service, characterization tests, formatting baseline | Low | Trivial |
| 1 | Reliability P0s: config, panic removal, Helloasso hardening, compose gaps | Medium | Per-commit |
| 2 | Auth/session/admin/moderation/privacy hardening | Medium–High | Per-commit |
| 3 | DB lifecycle, migrations, concurrency, query performance, backend modularity | High | Additive migrations + backup |
| 4 | Shared API boundary, validation, error/pagination contracts | Medium | Per-endpoint |
| 5 | Dioxus 0.7 frontend bugs, accessibility, moderation router hub, modularity/dedup, assets | Medium | Per-component |
| 6 | Build/deploy/CI hardening, security headers, docs/AGENTS update | Low–Medium | Config/docs revert |

---

### Phase 0 — Baseline safety net

**Goal:** make every later change verifiable before changing behavior.

**Files touched:**
- `.gitlab-ci.yml`
- `src/server/elo.rs`, `src/server/auth.rs`, `src/server/db.rs`, `src/api/moderation.rs`
- `.git-blame-ignore-revs` (new)
- `AGENTS.md` (formatting and DB test/CI guidance)
- all tracked `*.rs` files only in the isolated mechanical formatting commit

**Checklist:**
- [P0] Implement the locked D8 formatting baseline first, before any behavior change: land one isolated mechanical `cargo fmt --all` commit (formatting only, no logic/dependency edits), record its full commit hash in `.git-blame-ignore-revs`, then enable the `cargo fmt --all -- --check` gate in CI and verification from the following commits onward; update `AGENTS.md` to state that `cargo fmt --all` is clean and enforced (replacing the touched-files-only note) and update `AGENTS.md:66` to reflect that CI now has a test stage.
- [P0] Add an MR + default-branch `test` stage before `build-and-push` running `cargo check --all-targets`, wasm check, `cargo clippy --all-targets`, server tests, `cargo fmt --all -- --check`, and `dx check --web`. Current CI only builds/pushes on the default branch (`.gitlab-ci.yml:8-29`). The `test` job uses a CI `image` with C build tools/linker (`build-essential`) and `pkg-config` (e.g. non-slim `rust` image or project base image), installs the `wasm32-unknown-unknown` target and the pinned Dioxus CLI `0.7.10` matching `Dockerfile:13` (cached), and runs on a service-container-capable runner (verified by the Phase 0 smoke test below before requiring the job).
- [P0] Characterization tests: `verify_game` all branches (`src/server/elo.rs:62-94`), `escape_like` (`src/server/db.rs:538-543`), cookie parsing (`src/server/auth.rs:78-87`), `sanitize_username` (`src/api/moderation.rs:119-149`), and edge cases for rounding/placement/MoV without changing math (`src/server/elo.rs:97-326`). Preserve the existing 13 Elo + 2 Argon2 tests (`src/server/elo.rs:328-486`, `src/server/auth.rs:652-686`).
- [P1] Implement the locked D8 DB test job: add a GitLab CI service-container job with explicit `services: - name: postgres:17-alpine; alias: postgres` and job variables `POSTGRES_USER`, `POSTGRES_PASSWORD`, `POSTGRES_DB` matching `TEST_DATABASE_URL=postgres://user:pass@postgres:5432/db` (job-local credentials, never shared/dev/prod), wait for PostgreSQL with a `pg_isready`/TCP readiness loop before tests, and add a `TEST_DATABASE_URL`-gated `SELECT 1` SeaORM connectivity smoke test (plain connection, no D1 runner) so the CI non-skip guard passes from Phase 0 while local `cargo test` skips cleanly when unset. Make the CI DB job set `TEST_DATABASE_URL` and fail if zero DB tests execute. Phase 0 lands DB smoke test + service job; feature DB integration tests run under `TEST_DATABASE_URL` as their code lands (Phase 1 bootstrap failure, Phase 2 D4/D5, Phase 3 D1/D6/concurrency).
- [P1] Ensure CI job caching is sensible and checks run on merge requests, not only after merge.

**Risk / rollback:** Low. Revert CI/test commits; the formatting commit is isolated and mechanical and its hash is recorded in `.git-blame-ignore-revs` so history/blame can ignore it.

**Verification:**
```bash
cargo check --all-targets
cargo check --target wasm32-unknown-unknown --no-default-features --features web
cargo clippy --all-targets
cargo test --no-default-features --features server
dx check --web
cargo fmt --all -- --check   # D8 formatting gate (enforced after baseline commit)
```

**Done when:** MR/default pipeline blocks on checks, including the D8 formatting gate, the ephemeral `postgres:17-alpine` DB test job wiring, and the `TEST_DATABASE_URL`-gated `SELECT 1` SeaORM connectivity smoke test; the isolated formatting commit is landed and its hash recorded in `.git-blame-ignore-revs`; baseline is green; test count increases beyond 15; DB tests are gated by `TEST_DATABASE_URL` locally (skipping cleanly when unset) and CI supplies it through the service container with a non-skip guard; no runtime behavior changed.

---

### Phase 1 — Reliability P0s: no request-path panics, bounded Helloasso, config gaps

**Goal:** eager startup fails cleanly before serving on bad DB/config instead of panicking on the first request; request-path and Helloasso failures cannot abort a running server; containerized dev login works.

**Files touched:**
- `src/server/config.rs` (new), `src/server/mod.rs`
- `src/server/helloasso.rs`, `src/server/db.rs`, `src/server/auth.rs`, `src/server/access.rs`, `src/server/audit.rs`, `src/server/moderation.rs`, `src/server/utils.rs`
- `src/api/auth.rs`, `src/main.rs`
- `tests/` (new subprocess integration tests for eager startup success/exit paths)
- `docker-compose.yml`, `compose-infra.yaml`, `.env.example` (new)
- `AGENTS.md`

**Checklist:**
- [P0] Replace Helloasso env `unwrap()` with fallible config (`src/server/helloasso.rs:25-32`); validate `DATABASE_URL` is required and remove the hardcoded local fallback (`src/server/db.rs:48-50`). Locked policy: missing/invalid Helloasso env vars do NOT block startup; log a clear startup warning (no secret values) and fail cleanly with a user-safe HTTP 503 `ServerFnError` (mapped to `AppError::ServiceUnavailable` in the Phase 2 AppError sub-phase) / login error only when unknown-email login is attempted (never panic). `DATABASE_URL` remains strict eager fail-fast.
- [P0] Replace `expect()` in DB connection/schema bootstrap with `Result` and move DB initialization to eager fail-fast startup in `src/main.rs` (D2): add `db::init()` to validate `DATABASE_URL`, initialize the pool, run the legacy `init.sql`/`ensure_schema` path, and set the `DB` `OnceCell`; `db::get()` becomes a non-lazy `Result` lookup and never panics or triggers initialization. Run eager init before returning the router via an explicit `async fn run_server_startup() -> Result<(), ...>` invoked in a tokio runtime / `dioxus::serve` callback wrapper that on `Err` logs the sanitized cause and calls `std::process::exit(1)` (never returns `Err` to Dioxus's `.unwrap()` and never panics); any failure exits non-zero before requests (no lazy first-request bootstrap, no in-process retry loop). The legacy path remains only until Phase 3 replaces it with the D1 migration module. Update all `db::get().await` callers (`access.rs`, `audit.rs`, `auth.rs`, `moderation.rs`) to propagate errors, except `session::get_from_db` (returns `Option`) and `audit::log_activity_best_effort` (returns `()`), which handle `db::get()` `Err` with safe `None`/warn-log fallback (startup guarantees init succeeded before serving); release `panic = "abort"` (`Cargo.toml:48`) must not be reachable from a request path.
- [P0] Helloasso HTTP hardening: build one client with connect/request timeouts (`src/server/helloasso.rs:104`), check `error_for_status()`, avoid unbounded JSON/retries, and add single-flight token refresh so concurrent expired requests cannot race the rotating refresh token (`src/server/helloasso.rs:121-195`). Do not log payer responses/PII (`src/server/helloasso.rs:90-92`).
- [P0] Compose: add missing `HELLOASSO_SLUG`/`HELLOASSO_FORM_SLUG` to dev compose (`docker-compose.yml:32-34`); use required-variable syntax and avoid unvalidated raw DB URL interpolation or document URL-encoding constraints (`docker-compose.yml:31`, `compose-infra.yaml:17-24`). Add `.env.example` with all required dev/prod variables.
- [P1] Move `dotenvy::dotenv()` before logger initialization so `.env` can configure logging (`src/main.rs:31-37`); tests and smoke must not inherit the repo `.env` `DATABASE_URL` (run with cwd in a temp directory without `.env` or a controlled `dotenv` override); remove `SystemTime` unwrap in `src/server/utils.rs:5-9`.
- [P1] Add pure config-parsing tests (no env-var race conditions) and subprocess integration tests in `tests/` (spawning the binary via `CARGO_BIN_EXE_leaderboule` with an isolated `PORT`) for eager startup success and error paths: missing `DATABASE_URL`, unreachable DB (tested via an unused loopback port override), and bootstrap failure each exit non-zero before serving without panicking or performing lazy initialization. Run tests and manual smoke with cwd in a temp directory without `.env` (or with a controlled `dotenv` override) so the repo `.env` `DATABASE_URL` cannot leak in.

**Risk / rollback:** Medium because making `db::get()` fallible and moving initialization to eager startup touch multiple callers and startup order. Revert per commit; startup behavior is isolated from the Phase 3 migration changes.

**Verification:**
```bash
cargo check --all-targets
cargo check --target wasm32-unknown-unknown --no-default-features --features web
cargo clippy --all-targets
# Subprocess tests in tests/ spawn the binary from a temp cwd without .env (or controlled dotenv override), isolated PORT, and DB-down via an unused loopback port override.
cargo test --no-default-features --features server
cargo fmt --all -- --check
# DB-backed tests (D8): Phase 1 bootstrap-failure DB test; pre-3a DB tests use isolated databases/schemas:
TEST_DATABASE_URL=postgres://leaderboule:leaderboule@127.0.0.1:5432/leaderboule_test \
  cargo test --no-default-features --features server
dx check --web
docker compose config
```
Plus manual smoke (manual only; never in automated tests since unknown-email login calls the real Helloasso API, `AGENTS.md:37`), run from a temp directory without `.env` (or with a controlled `dotenv` override) and an isolated `PORT`: start with missing `DATABASE_URL` and DB down (via an unused loopback port override); confirm eager startup logs a clear error and exits non-zero before serving (not a panic, no lazy first-request init). Separately verify missing/invalid Helloasso vars do not block startup (clear warning without secret values), unknown-email login fails cleanly with a user-safe HTTP 503 `ServerFnError` (mapped to `AppError::ServiceUnavailable` in the Phase 2 AppError sub-phase) / login error and never panics; start dev compose and confirm first unknown-email login works when slugs are configured and fails cleanly without panic when they are missing.

**Done when:** no `unwrap`/`expect` on config, startup or request paths in touched modules; DB config/connect/bootstrap failure logs a clear error and exits non-zero eagerly before serving via the `dioxus::serve` wrapper (`std::process::exit(1)`, never returning `Err` to Dioxus or panicking), with no lazy first-request init; `db::init()` populates `DB` and `db::get()` is a non-lazy `Result` lookup (with safe `None`/warn-log fallback in `get_from_db`/`log_activity_best_effort`); subprocess startup tests in `tests/` pass; missing/invalid Helloasso env vars warn at startup without blocking and return a user-safe HTTP 503 `ServerFnError` (mapped to `AppError::ServiceUnavailable` in the Phase 2 AppError sub-phase) without panic; dev compose forwards all four Helloasso variables; Helloasso calls are timeout-bounded; PayerInfo is not logged; checks green.

---

### Phase 2 — Auth, session, moderation and privacy hardening

**Goal:** close session/account/admin security gaps, remove sensitive logging, add origin/input hardening (without rate limiting per D7), and establish the shared `AppError` boundary so raw internal errors stop leaking to clients.

**Files touched:**
- `src/api/error.rs` (new shared), `src/api/mod.rs` (`pub mod error;`), `src/server/error.rs` (new server adapter), `src/server/config.rs`, `src/server/mod.rs`
- `src/server/auth.rs`, `src/server/access.rs`, `src/server/moderation.rs`, `src/server/audit.rs`, `src/server/db.rs`, `src/server/entities/user_cred.rs`
- `src/api/auth.rs`, `src/api/moderation.rs`, `src/api/db.rs`
- `src/init.sql`
- `src/main.rs`
- `compose-infra.yaml`, `.env.example`, `docker-compose.yml` (wire `PUBLIC_ORIGIN` for D7 Origin/Host enforcement: production `https://${HOST}`, dev `http://localhost:8080`; set `http://localhost:${APP_PORT}` when `APP_PORT != 8080`)
- `src/client/login.rs`, `src/client/account.rs`, `src/client/logout.rs`, `src/client/moderation.rs` (AppError call-site migration; login and moderation also cover the D4 forced-change prompt and one-time temporary-password display; moderation role controls reflect D5 env override)
- `README.md`, `AGENTS.md` (README security/operations notes for accepted residual D4 first-login Helloasso email-trust and D7 unthrottled-auth/single-instance Traefik risks; update AGENTS for Phase 2 behavior)
- `Cargo.toml`, `Cargo.lock` only if a new direct crate or `tower` test dependency is introduced (none required: temp passwords use existing `uuid` v4, D7 tests use pure helpers)

**Checklist:**

#### 2a — Logging, session safety, D7 request boundary & input bounds
- [P1] Remove session-token and PII logging (`src/server/auth.rs:161,187-190,233-236,345,362,373,390`, `src/api/auth.rs:13`). Log opaque IDs/outcomes only.
- [P1] Session robustness: distinguish DB failure from missing/expired session; never delete a session on transient DB error (`src/server/auth.rs:103-130`). Self-service password change revokes **other** sessions for the user (`user_id = ? AND id != current_session_id`) while keeping the current session (`src/server/auth.rs:610-648`; D4 admin reset/rotation still revokes all sessions unconditionally; reset already revokes at `src/server/moderation.rs:438-442`). Make logout clear the cookie even if session deletion fails or session is absent (`src/api/auth.rs:90-97`).
- [P1] Implement locked D7 request-boundary protections without rate limiting:
  - **No limiter:** do not add app-level or edge rate limiting, `src/server/rate_limit.rs`, per-IP/per-account counters, lockouts, or rate-limit env/config; no endpoint returns `AppError::RateLimited` (the variant remains only for generic framework/upstream 429 mapping per D3). Document the accepted residual unthrottled login/password/Helloasso risk and single-instance Traefik topology in `README.md` security/operations notes (finalized in Phase 6b).
  - **Origin/Host validation:** parse/validate `PUBLIC_ORIGIN` in `src/server/config.rs` at startup per D7: required and startup-fail-fast in release/production unless an explicit non-default config is provided; in local debug/dev (`dx serve`) it defaults to `http://localhost:8080` only when unset (and must be set to `http://localhost:${APP_PORT}` when `APP_PORT != 8080`); parse each comma-separated entry to normalized `(scheme, host, effective_port)` (production `https://${HOST}`, dev `http://localhost:8080`). Factor pure `check_origin_host(method, headers, origin_config)` and place it **first** in `server_auth_guard` before DB/session/moderation work; reject state-changing `/api/*` requests (`POST`/`PUT`/`PATCH`/`DELETE`) with 403 when `Origin` is missing/unparseable or not an allowed `(scheme, host, port)` tuple or when `Host` does not resolve to the same allowed host:port authority (default ports 80/443 normalized), before handlers run (`src/server/auth.rs:221-284`). Keep `SameSite=Lax` (`src/server/auth.rs:176`), add no CORS headers, and ignore `X-Forwarded-*` headers for security decisions (single instance behind Traefik preserves public Host/Origin).
  - **Password max length:** add a maximum password length (e.g. 128 characters) inside pure `verify_password_validity` before Argon2 (`src/server/auth.rs:579-584`), returning a validation error without hashing; call it from create/change and let D4 rotation inherit it once `2c` adds the rotation endpoint; keep min 8 until Phase 4 centralizes validators.
  - **Deploy wiring (same phase):** add `PUBLIC_ORIGIN=https://${HOST}` to `compose-infra.yaml` and `PUBLIC_ORIGIN=http://localhost:8080` to `.env.example` / dev `docker-compose.yml` (set `http://localhost:${APP_PORT}` when `APP_PORT != 8080`) in the same phase that enables Origin/Host enforcement so deployments between Phases 2 and 6 cannot break login/mutations; verify with `docker compose -f compose-infra.yaml config` (prod; required env vars set) and `docker compose config` (dev).
- [P1] Enforce username validation server-side on both self-service and moderation paths (`src/api/moderation.rs:119-149`, `src/server/auth.rs:443-518`, `src/server/moderation.rs:343-363`); enforce generated username length against `src/init.sql:35` (`src/server/auth.rs:395-405`).
- [P1] Bound pagination and search inputs (`src/server/db.rs:211,455`, `src/server/moderation.rs:136,688,1043`) to prevent negative-offset cast errors and oversized queries.

#### 2b — `AppError` foundation & auth/moderation endpoint migration
- [P1] Start the locked D3 error migration: add shared `AppError` in `src/api/error.rs` (with the D3 `AsStatusCode` impl); keep `db::db_err` returning `ServerFnError` in 2b and in `src/server/error.rs` implement server-side `From<DbErr>`/`From<reqwest::Error>` (and `From<ServerFnError> for AppError`) and sanitize at the `src/api/auth.rs` and `src/api/moderation.rs` boundaries (`AppError::Internal` drops source strings). Migrate `src/api/auth.rs` and `src/api/moderation.rs` plus their immediate UI call sites (`src/client/login.rs`, `account.rs`, `logout.rs`, `moderation.rs`) from nested `Result<Result<T, String>, ServerFnError>` to `Result<T, AppError>`. Replace raw `DbErr`/Argon2/reqwest strings (`src/server/db.rs:118-120`, `src/server/auth.rs:568-569,635-638`, `src/server/helloasso.rs:85-88`) with sanitized `AppError` variants and log only source details server-side. Change `db_err` and remaining `db.rs`/`api/db.rs` signatures in Phase 4; Phase 4 completes every remaining server function and client call site. Before migrating all endpoints, verify the exact `dioxus = 0.7.10` `ServerFnError` typed-error serialization/deserialization API in the pinned crate and prove a round-trip test.

#### 2c — D4 temporary-password reset & forced first-login rotation
> **Review gate:** Run `rust-reviewer` + `security-auditor` + `db-perf-reviewer` after this 2c session (credentials, reset flows, schema bootstrap) and again after 2d (admin privilege rules).

- [P1] Implement locked D4 admin-issued temporary password reset and forced first-login rotation:
  - **Schema/state:** add `must_change_password BOOLEAN NOT NULL DEFAULT FALSE` to `user_creds` in `src/init.sql`, update `src/server/entities/user_cred.rs`, and add an idempotent additive `ALTER TABLE user_creds ADD COLUMN IF NOT EXISTS must_change_password BOOLEAN NOT NULL DEFAULT FALSE` in the legacy eager bootstrap in `src/server/db.rs` that executes unconditionally on **every** startup (outside/after the `if already_initialized { return; }` early return, in the same commit as the entity field, before serving traffic) so existing production DBs gain the column before D1 migrations exist; Phase 3's `0001_baseline.sql` captures the column and removes the legacy bootstrap. Expose the password state (`must_change_password` / needs reset) in `ModerationUserDetail` (`src/api/moderation.rs`) and the moderation inspector, replacing the old "next login password becomes the password" copy.
  - **Reset:** generate a high-entropy random temporary password from OS randomness using existing `uuid` v4 (`Cargo.toml:33`, no new crate): `format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())` (64 hex chars, 244 bits entropy, within min 8/max 128); hash it with Argon2; replace any existing `user_creds` hash or insert the missing row with `must_change_password = true`; revoke all target sessions; record `reset_password` audit details without the secret (in `audit_logs`). Return the plaintext once in a typed reset response (e.g. `IssuedTemporaryPassword`) to the acting admin; the moderation UI displays/copies it once and never persists/logs/redisplays it; self-reset holds a blocking modal with the temporary password, then navigates to `Route::Login` on acknowledgment (session already revoked server-side).
  - **Login/rotation:** remove `UserAuthTry::NonexistentCredentials` self-claim handling from `src/api/auth.rs:55-84` and `src/server/auth.rs:545-576`; passwordless accounts (including legacy accounts left without credentials by the old reset flow) refuse login until an admin reset. `login` returns `Result<LoginOutcome, AppError>` with shared `LoginOutcome { Success, PasswordChangeRequired }` in `src/api/auth.rs` (no new `AppError` variant, no nested `Result`). Login with a temporary password returns `PasswordChangeRequired` without creating a session; `src/client/login.rs` renders a dedicated new-definitive-password + confirmation form. Completion server fn `complete_password_change(email, temporary_password, new_password) -> Result<(), AppError>` is session-independent (Origin/Host checked per D7) and in one transaction locks `user_creds` `FOR UPDATE`, re-verifies the temp hash + `must_change_password == true`, and calls `verify_password_validity` (including max length); it rejects reuse of the temporary password, updates the hash + clears the flag + revokes sessions + creates the normal session, and logs `password_changed`/`login` via `log_activity` (`activity_logs.kind` allowed values in `src/init.sql:118-124`; labels in `src/server/moderation.rs:78-88`) — with `reset_password` audit in `audit_logs`. Use the D3 `AppError` contract for changed/new endpoints.
  - **No email verification:** add no mailer, verification tokens, mailbox proof, or self-service email reset; keep the existing Helloasso first-login email matching (`src/api/auth.rs:32-53`, `src/server/auth.rs:358-385`) and document the accepted residual first-login account-claim risk in `README.md` security/operations notes (finalized in Phase 6b).

#### 2d — D5 `ADMIN_EMAILS` runtime override
*(Note: the D6 `normalize_email` shared helper still arrives in 3a; keep 2d `ADMIN_EMAILS` parsing/normalization and `is_env_admin` helpers self-contained in `src/server/config.rs`/`src/server/access.rs` until then.)*

- [P1] Implement locked D5 `ADMIN_EMAILS` runtime override semantics:
  - **Startup/config and effective role:** parse, trim/lowercase, deduplicate, and validate `ADMIN_EMAILS` once at eager startup (`src/server/config.rs`), scoping env changes to container restart. Effective admin is computed read-only as `users.role == admin || email in ADMIN_EMAILS` in `access::is_admin`/`is_admin_user_id`/`require_admin`/session middleware and reflected in `get_access`, moderation summaries/details, `is_env_admin` badges, and role controls. Remove the startup `sync_env_admins` DB call (`src/server/db.rs:65-69`) and the `ensure_env_admin_role` DB rewrite path (`src/server/access.rs:82-146`; call sites in `src/server/auth.rs`/`access.rs`) so env admins are never written into `users.role` (or reactivated/cleared via env sync) at startup/login; `create_user_record_in_db` (`src/server/auth.rs:409-413`) always stores `role = User` even for env emails, with admin access coming only from the override.
  - **Removal semantics:** removing an email from `ADMIN_EMAILS` and restarting revokes the env override for subsequent requests without a DB write, migration, or session purge (access is recomputed per request); removal never deletes the user or rewrites `users.role`. A persisted `role = 'admin'` (manual or legacy old-sync promotion) remains an admin in the DB/admin list until explicitly demoted, while an env-only admin (`role = 'user'`) loses admin access when the override disappears.
  - **Protection boundary:** keep existing protection against demotion/sanction in `moderation::set_role`, `moderation::apply_sanction`, and UI role controls while the email is listed; once removed, env protection is gone and ordinary rules apply (a persisted admin can be demoted by another admin and then sanctioned; an env-only admin is already a regular user); keep the self-demotion guard.
  - **Legacy rows/tests/docs:** treat existing `role = 'admin'` rows left by the old `sync_env_admins` as persisted admins (no automatic demotion/reconciliation; manual demotion possible), document restart-to-apply and this historical artifact; add tests for env parsing, effective role, startup/login/new-user non-persistence, removal behavior for env-only vs persisted admins, protection lifting, and no schema migration.

**Risk / rollback:** Medium–High because session/reset behavior is user-visible. Roll back per 2a/2b/2c/2d commit; the D4 `user_creds.must_change_password` column is additive with a `FALSE` default and can remain in place if code is rolled back. Reverting the code after temporary passwords were issued would let old code accept a temporary password as a normal login until the fixed build returns, so operators should reset affected accounts again after redeploying. D5 requires no schema change and rolls back with the access/config call-site changes; reintroducing persistence on rollback would recreate the old env-admin sync behavior. D7 adds config/middleware/validation only (no schema or limiter state); rollback removes Origin/Host enforcement and restores unvalidated requests, and there is intentionally no rate-limit state to roll back.

**Verification:**
```bash
cargo check --all-targets
cargo check --target wasm32-unknown-unknown --no-default-features --features web
cargo clippy --all-targets
cargo test --no-default-features --features server
cargo fmt --all -- --check
# DB-backed tests (D8): D4/D5 tests; pre-3a DB tests use isolated databases/schemas:
TEST_DATABASE_URL=postgres://leaderboule:leaderboule@127.0.0.1:5432/leaderboule_test \
  cargo test --no-default-features --features server
dx check --web
docker compose config
docker compose -f compose-infra.yaml config   # with required env vars set
! docker compose -f compose-infra.yaml config # expected failure when a required env var is unset/empty
```
Plus tests/manual checks: `docker compose -f compose-infra.yaml config` (with required env vars set) confirms `PUBLIC_ORIGIN` is wired (`https://${HOST}` in `compose-infra.yaml`) and `! docker compose -f compose-infra.yaml config` fails when required vars are unset/empty, while `docker compose config` confirms dev wiring (`http://localhost:8080` in `.env.example` / dev `docker-compose.yml`); 2b `AppError` serde/status/`From<ServerFnError>` tests pass (including the pinned `dioxus = 0.7.10` typed-error round-trip test) and migrated auth/moderation endpoints return no raw internals; token/PII and temporary passwords absent from logs/audit rows; self-service password change revokes other sessions while keeping the current session, and admin reset/rotation revokes all sessions; D4 admin reset generates a random `Uuid::new_v4()`-derived temporary password shown once to the admin, replaces/inserts `user_creds` with `must_change_password = true`, revokes sessions, and records `reset_password` in `audit_logs`; `login` returns `Result<LoginOutcome, AppError>` with `PasswordChangeRequired` without creating a session and enters the forced new-password prompt; session-independent `complete_password_change` locks `user_creds` `FOR UPDATE` under concurrent requests (no `AppError` variant/nested `Result`), validates policy (including password max length via `verify_password_validity` before Argon2), rejects the temporary password as the new one, atomically replaces the hash, clears the flag, revokes sessions, creates the normal session, logs `password_changed`/`login` in `activity_logs` (existing allowed kinds), and invalidates the temporary password; passwordless/old-reset accounts cannot claim themselves and require admin reset; self-reset blocking modal shows the temporary password then navigates to `/login`, and no-email-verification flow works; D5 env parsing/effective admin override works with no DB role writes at startup/login/new-user creation; removing an env-only admin revokes admin, removing a persisted admin does not rewrite `role` but lifts env protection so demotion works, and persisted admin rows stay until manual demotion; `ADMIN_EMAILS` removal behavior matches D5; D7 has no rate limiter/counter/lockout state and no `RateLimited` emission, pure `check_origin_host` runs first in `server_auth_guard` before DB/session/moderation work, `PUBLIC_ORIGIN` is fail-fast in release/prod and defaults to `http://localhost:8080` only in local debug/dev when unset, normalized `(scheme, host, effective_port)` tuples and `Host` authority equality are tested (default ports normalized), valid same-origin state-changing `/api/*` passes, missing/mismatched Origin or mismatched Host is rejected 403, GET/static requests are unaffected, X-Forwarded headers are ignored, password max rejection is via pure `verify_password_validity` before `create_hash`, and Helloasso casing has pure unit tests on `aggregate_payers`/`HelloassoResponse` with zero network calls; oversized page/search rejected; username sanitizer enforced server-side.

**Done when:** all listed P1 findings in 2a, 2b, 2c and 2d are fixed (including locked D4 temporary-password reset/forced rotation, locked D5 env override semantics, and locked D7 no-rate-limit + Origin/Host + password max-length behavior; residual first-login Helloasso email-trust and unthrottled-auth risks explicitly documented in `README.md` security/operations notes); `PUBLIC_ORIGIN` is required and startup-fail-fast in release/prod, defaults to `http://localhost:8080` only in local debug/dev when unset, uses normalized `(scheme, host, effective_port)` allowlist plus `Host` authority equality, is wired for production and dev in the same phase that enables Origin/Host enforcement, and is confirmed by `docker compose -f compose-infra.yaml config` (prod) and `docker compose config` (dev); the `AppError` foundation compiles for server and wasm and migrated auth/moderation endpoints return no raw internals; no sensitive logs; tests cover session revocation (other sessions on self-service change, all on admin reset/rotation), D4 `LoginOutcome`/session-independent concurrency-safe reset/rotation flow with `activity_logs`/`audit_logs`, D5 env-admin semantics (effective override, non-persistence, removal/protection), D7 Origin/Host/password-bound behavior (with no rate limiter), validation bounds, and error mapping; checks green.

---

### Phase 3 — Database lifecycle, integrity, concurrency and backend modularity

**Goal:** versioned schema, correct concurrent game/stat mutations, efficient queries/indexes, configurable pool/timeouts, and a pragmatic module split.

**Files touched:**
- `migrations/0001_baseline.sql`, `migrations/0002_integrity_and_indexes.sql` (new), `src/server/migrations.rs` (new)
- `Cargo.toml`, `Cargo.lock` (`sha2` for stable migration checksums)
- `src/api/validation.rs` (new shared `normalize_email`; expanded with remaining validators in Phase 4), `src/api/mod.rs` (`pub mod validation;`), `src/api/auth.rs`
- `src/server/db.rs` (connection/init/error/helpers), `src/server/games.rs` (new), `src/server/leaderboard.rs` (new)
- `src/server/moderation/` (new directory replacing `src/server/moderation.rs`: `mod.rs`, `users.rs`, `games.rs`, `sanctions.rs`, `queries.rs` or similar)
- `src/server/elo.rs`, `src/server/auth.rs`, `src/server/access.rs`, `src/server/helloasso.rs`, `src/server/mod.rs`, `src/server/config.rs`
- `src/init.sql` (removed; schema content moves to `migrations/0001_baseline.sql`; no direct runtime execution)
- `src/server/test_support.rs` (new, `cfg(test)`; declared `#[cfg(test)] mod test_support;` in `src/server/mod.rs`)
- `src/server/entities/*` only if a later migration adds/changes columns (the D4 `user_creds.must_change_password` column is already added in Phase 2 and captured in `0001_baseline.sql`)
- `.env.example` (pool env vars)
- `AGENTS.md`, `README.md`

**Checklist:**

#### 3a — Migrations, indexes, email normalization & pool
> **Gate:** Take and verify a production `pg_dump` backup and test baseline-marking on a prod schema clone before deploying `0001`/`0002`.
> **Commit order (D6):** Commit A lands the D1 migration runner + `0002` data/index migration (old exact lookup still finds existing rows for existing casing; migrations complete before serving). Commit B lands `normalize_email` and switches boundary/lookup queries to `email = normalized`. Never deploy a commit where `email = normalized` lookup runs before `0002` has normalized stored rows.

- [P1] Implement the locked D1 migration module (`src/server/migrations.rs` + embedded `migrations/*.sql`, single crate; `src/init.sql` is no longer executed at runtime):
  - **Runner:** migration runner takes an explicit `&DatabaseConnection` (or `&impl ConnectionTrait` where transactions allow, i.e. a pinned `&DatabaseConnection` session); create/check `schema_migrations (version PRIMARY KEY, name, checksum, applied_at)`; take a PostgreSQL session advisory lock for the whole run; apply each pending migration in its own transaction and insert its row only after commit; verify stable SHA-256 checksums (via `sha2` in `Cargo.toml`) of already-applied migrations and abort on drift; detect the existing `users` table with search-path-relative `to_regclass('users')` (never `'public.users'`).
  - **Existing production DB:** when `schema_migrations` is absent/empty and `users` exists, in the baseline-marking transaction first execute `ALTER TABLE user_creds ADD COLUMN IF NOT EXISTS must_change_password BOOLEAN NOT NULL DEFAULT FALSE` (idempotent no-op post-Phase 2) before full baseline verification and before marking `0001` applied, then verify the expected baseline schema (core tables/columns including the Phase 2 D4 `user_creds.must_change_password` flag, generated columns and `users_sync_best_elo` trigger per `migrations/0001_baseline.sql`), then record `0001_baseline` as applied without replaying its DDL, so pre-Phase-2 and post-Phase-2 production DBs both converge to `0001_baseline.sql`; abort with a clear operator message if verification fails; never reset/wipe/recreate the database.
  - **Fresh DB:** apply `0001_baseline` transactionally, record it, then apply pending `0002+` migrations.
  - **Failure behavior:** baseline/checksum failure, the defensive D6 duplicate-email guard failure, or SQL error fails migration/DB initialization with a clear error and logs the failing version/cause; eager startup then exits non-zero before serving (D2, no retry loop); later schema changes are new forward-only additive migrations and applied files are never edited.
- [P1] Add `migrations/0002_integrity_and_indexes.sql` with the locked D6 email migration and missing indexes:
  - **D6 normalization:** preflight `lower(btrim(email))` duplicates as a defensive guard that aborts with a clear report if unexpected duplicates exist (never merge/delete accounts; legacy data is confirmed duplicate-free), then `UPDATE users SET email = lower(btrim(email)) WHERE email <> lower(btrim(email))` and `CREATE UNIQUE INDEX users_email_lower_unique_idx ON users (lower(email))`; keep `users_email_unique`. This lives in `0002` so both fresh DBs and existing production DBs (baseline-marked at `0001`) receive it before serving.
  - **Other indexes:** `users(member_since DESC, username ASC)` for moderation ordering (`src/server/moderation.rs:133-140`) and `games(played_at DESC, id DESC)` matching query order (`src/init.sql:81`, `src/server/moderation.rs:713`).
- [P1] Implement locked D6 email normalization: add the shared pure `normalize_email` helper (`trim` + lowercase) in `src/api/validation.rs`; apply it at every boundary—server entry/login and DB helpers (`src/api/auth.rs`, `src/server/db.rs:131-137`), user creation and Helloasso request/comparison (`src/server/auth.rs:358-385,389-440`, `src/server/helloasso.rs:64-93,219-241`), and `ADMIN_EMAILS` matching (`src/server/access.rs:29-43`) while keeping the D5 startup-normalized config. Store only canonical emails, normalize lookup inputs for index-friendly `email = normalized` queries, and normalize Helloasso payer emails before comparison/storage; the legacy data update and unique `lower(email)` index are in `0002_integrity_and_indexes.sql` (D6 migration).
- [P1] Pool configuration: env-driven max/min connections plus `acquire_timeout`, `idle_timeout`, `max_lifetime`, and statement timeout (`src/server/db.rs:52-57`) parsed in `src/server/config.rs` and documented in `.env.example`. Add config tests.
- [P1] Test harness: `src/server/test_support.rs` is declared as `#[cfg(test)] mod test_support;` in `src/server/mod.rs` (module only compiled under `cargo test`). `TEST_DATABASE_URL` points to an existing admin/base database used by the harness to create isolated ephemeral test databases (or schemas with per-test `search_path` set on every connection in the test pool). Because `Cargo.toml` is a binary-only crate (only `src/main.rs`, no `src/lib.rs`), integration tests in `tests/` cannot import `src/server/*`; DB tests calling internal functions must live as `#[cfg(test)]` unit tests inside `src/` gated at runtime on `TEST_DATABASE_URL` using `src/server/test_support.rs`, while `tests/` stays limited to Phase 1 subprocess startup tests that only spawn `env!("CARGO_BIN_EXE_leaderboule")`.

#### 3b — Concurrency, transactions, query fixes & cleanup
- [P1] Concurrency fixes:
  - `register_game`: start transaction before cooldown check/participant read; lock participant user rows in deterministic order; re-check cooldown inside the transaction; compute Elo from locked state (`src/server/db.rs:296-342,359-380`).
  - `update_game`/`delete_game`: lock the game row `FOR UPDATE` before reading; lock affected users in deterministic ID order (`src/server/moderation.rs:820-852,977-1007`).
  - `update_stats`: lock the target user row before read/write (`src/server/moderation.rs:293-326`).
  - Keep `won_score > lost_score` and `won_score >= 3` domain checks in `update_game` (`src/server/moderation.rs:779-787`); remove only the checks already covered by `elo::verify_game` (max score > 13 and duplicate players, since `verify_game` is already called at `src/server/moderation.rs:807` and checks team sizes/emptiness/max ≥ 3 given `won_score > lost_score`; `src/server/elo.rs:62-94`). Elo math stays frozen.
  - Fix `list_games` total for empty/out-of-range pages (`src/server/moderation.rs:690-727`); add `id` tiebreaker to game history ordering (`src/server/db.rs:460-465`).
- [P1] Transactional account creation: insert user + credentials in one transaction (`src/server/auth.rs:378-381,389-440`). Replace constraint-name string matching with typed DB error inspection (`src/server/auth.rs:465-470`, `src/server/moderation.rs:385-389`).
- [P2] Query performance: remove/isolate `g.id::text ILIKE` from broad game search (`src/server/moderation.rs:702-712`); keep the global-rank leaderboard CTE untouched (`src/server/db.rs:189-208`). Do not add `pg_trgm` GIN indexes (`src/server/db.rs:204,210,256-266`, `src/server/moderation.rs:115-121`) or benchmark-gated query tuning in Phase 3 (those `ILIKE` sites stay as-is; no `0003` migration).
- [P2] Add periodic/opportunistic expired-session cleanup: delete expired sessions **not** presented via cookies (`sessions_expires_at_idx`, now in `migrations/0001_baseline.sql`, and `src/server/auth.rs:131-137`); spawn one periodic task from DB init in `db.rs` with a fixed interval const, handling `db::get()` `Err` without panic.

#### 3c — Structural split & observability
*(Pure refactor + logging: zero behavior change)*
- [P2] Pragmatic modularity: split `src/server/db.rs` into connection/init/error + domain query modules; split `src/server/moderation.rs` into domain submodules; move `UserWithElo` out of `db.rs:36-43` so `elo.rs:6` no longer depends on the DB module. Keep `pub use` re-exports in `db.rs` for moved query functions so `src/api/db.rs` callers remain unchanged. Keep plain functions and `&impl ConnectionTrait` for transaction/testability; no generic repository traits.
- [P2] Add structured error/query observability without PII; keep `sqlx_logging(false)` off (`src/server/db.rs:57`): no query-text or per-query timing logs, structured operation/error context only.

**Risk / rollback:** High because migrations and locking touch core data paths. D1 migrations are versioned, additive and forward-only; verify a production backup before the first migration deployment, baseline-mark the existing DB without replaying DDL, and never edit applied migration files. Code changes revert per commit while the schema stays additive-compatible; schema corrections use a new forward migration, not a data reset.

**Verification:**
```bash
cargo check --all-targets
cargo check --target wasm32-unknown-unknown --no-default-features --features web
cargo clippy --all-targets
cargo test --no-default-features --features server
cargo fmt --all -- --check
dx check --web
# DB-backed tests (D8): local run against an explicit throwaway test DB;
# CI supplies TEST_DATABASE_URL from the ephemeral postgres:17-alpine service:
TEST_DATABASE_URL=postgres://leaderboule:leaderboule@127.0.0.1:5432/leaderboule_test \
  cargo test --no-default-features --features server
```
Add DB tests for: fresh DB applying `0001_baseline`; existing production-like schemas (both pre-Phase-2 lacking the D4 `user_creds.must_change_password` column and post-Phase-2 with it) being verified and baseline-marked without DDL replay and converging to `0001_baseline`; failed baseline verification aborting; a migration failure causing eager startup to exit non-zero before serving (D2); stable SHA-256 checksum drift and concurrent migration attempts; D6 `0002` normalizing legacy mixed-case emails in place with IDs/relations preserved, defensive duplicate guard aborting without merge/delete, unique `lower(email)` index rejecting case variants, canonical login with mixed-case/whitespace input, Helloasso comparison casing via pure unit tests on `aggregate_payers`/`HelloassoResponse` with zero network/Helloasso calls, and env-admin matching; D4 temporary-password reset/forced-rotation concurrency/transaction stress and redaction; concurrent `register_game` cooldown/Elo; concurrent update/delete of same game; `update_stats` vs `register_game`; and `list_games` out-of-range total. All these DB-backed tests run in the locked D8 CI service-container job against an ephemeral database isolated per test/test module via the D1 migration runner. Use `EXPLAIN` on hot queries.

**Done when:** fresh DB applies `0001_baseline` and subsequent migrations; existing production DB (pre-Phase-2 without and post-Phase-2 with the D4 column) converges to `0001_baseline`, is verified/baseline-marked without DDL replay, and receives pending migrations with data preserved (no reset); migration failure exits eager startup non-zero before serving (D2); migration tests cover baseline verification (including both pre/post-Phase-2 D4 column states), stable SHA-256 checksum drift, advisory lock and the D6 normalization/index/duplicate guard; D4 rotation concurrency/redaction DB tests pass; D6 email normalization is implemented at all boundaries with case-insensitive lookup/Helloasso matching and canonical stored/displayed emails; concurrency tests show no lost updates/double reversal/cooldown bypass; pool timeouts configurable; modules split and compile; no raw SQL/`DbErr`/SQLSTATE internals in client-facing `AppError`/HTTP responses, and logs contain structured operation context + source error details with no secrets or PII (emails/passwords/tokens); all checks green.

---

### Phase 4 — Shared API boundary and contracts

**Goal:** complete the shared `AppError` contract and consistent auth/validation semantics at every `#[server]` endpoint and client call site, with no server-only leakage into shared/client code.

**Files touched:**
- `src/api/auth.rs`, `src/api/db.rs`, `src/api/moderation.rs`, `src/api/types.rs`, `src/api/utils.rs`
- `src/api/validation.rs` (shared validators; `normalize_email` introduced in Phase 3), `src/api/pagination.rs` (new: `Page<T> { items: Vec<T>, page: u64, total: u64 }`), `src/api/mod.rs` (`pub mod pagination;`), `src/api/error.rs` (shared `AppError` introduced in Phase 2; finalize coverage/tests)
- `src/server/error.rs`, `src/server/auth.rs`, `src/server/access.rs`, `src/server/db.rs`, `src/server/helloasso.rs`, `src/server/moderation/` (helpers/caching/error conversions)
- client call sites only: `src/client/login.rs`, `account.rs`, `logout.rs`, `navbar.rs`, `leaderboard.rs`, `history.rs`, `new_game.rs`, `moderation.rs`, `components/team_entry.rs` (mechanical `AppError` adaptation; visual/UI polish stays Phase 5)

**Checklist:**
- [P1] Centralize shared pure validation in `src/api/validation.rs`: reuse the D6 email normalizer plus email format, username sanitize/validate, password min/max, search length, page bounds, game validation reuse. Server remains authoritative; never rely on `src/client/moderation.rs:779` calling the sanitizer (`src/api/moderation.rs:119-149`).
- [P1] Standardize session/auth helpers in server functions while preserving defense-in-depth middleware and `require_admin` (`src/api/moderation.rs:152-278`, `src/server/auth.rs:247-261`, `src/server/access.rs:201-236`). Reduce redundant per-request user fetches where practical (e.g., request-extension caching of authenticated user/access info); keep the explicit `require_admin` check.
- [P1] Complete the locked D3 server contract: all remaining `#[server]` functions (including `src/api/db.rs`) return `Result<T, AppError>` directly (delete nested `Result<Result<T, String>, ServerFnError>` and API-visible `ServerFnError`); change `db::db_err` and remaining `db.rs` signatures to `AppError`; map expected domain failures to the matching variant/status; in server-only `src/server/error.rs` map `DbErr`/reqwest/Argon2/serialization/configuration failures after structured server-side logging to `Internal`/`ServiceUnavailable`. Raw SQL/schema/Argon2/upstream text must never cross the wire; HTTP middleware rejections map consistently through `From<ServerFnError>`. Add tests for `AppError` serde round-trip, status mapping, conversion redaction, and each endpoint rejection class.
- [P1] Complete client `AppError` handling: every client call site consumes `Result<T, AppError>` (no nested `Ok(Ok)`/`Ok(Err)` matches), uses `AppError`'s canonical French `Display`/helpers, and maps variants to UI behavior: `Validation` inline/field errors, `InvalidCredentials` login copy, `Unauthenticated` login redirect, `Forbidden` access-denied/404 for moderation, `RateLimited` wait/retry hint (generic framework/upstream 429 mapping only; D7 adds no limiter), `Network`/`ServiceUnavailable` retry banner, `Internal` generic apology without internals. Remove raw `SERVER ERROR >` / `Oulah... Erreur` strings; shared `Feedback` rendering lands in Phase 5. Client-side validation remains UX-only and the server `AppError` stays authoritative.
- [P2] Pagination contract: with internal-only endpoints there are no external consumers requiring compatibility shims, so adopt `Page<T> { items: Vec<T>, page: u64, total: u64 }` in `src/api/pagination.rs` for leaderboard/history/moderation lists (replacing `ModerationUserPage`/`ModerationGamePage` or mapping them explicitly), expose the 3b-fixed `list_games` total through `Page<T>`, add `total` counts for leaderboard/history, and update client call sites. Current `PageSwitcher` has no total and enables Next unconditionally (`src/client/components/page_switcher.rs:4-31`).
- [P2] Audit feature separation: no SeaORM/tokio/argon2/reqwest imports in `src/api/` or client-reachable shared code (`Cargo.toml:14-36`); keep server-only logic behind `#[server]` bodies or server modules. Existing `#[cfg(feature = "server")]`/`cfg_attr` SeaORM derives on shared enums in `src/api/types.rs` are allowed (never compiled on wasm); unguarded server-only imports are forbidden.

**Risk / rollback:** Medium because it touches every endpoint; roll back per endpoint/commit. Server and wasm deploy together and there are no external clients, so the `AppError` contract change is atomic.

**Verification:**
```bash
cargo check --all-targets
cargo check --target wasm32-unknown-unknown --no-default-features --features web
cargo clippy --all-targets
cargo test --no-default-features --features server
cargo fmt --all -- --check
# DB-backed tests (D8): auth/error boundary tests:
TEST_DATABASE_URL=postgres://leaderboule:leaderboule@127.0.0.1:5432/leaderboule_test \
  cargo test --no-default-features --features server
dx check --web
```
Add unit tests for all shared validators, `AppError` serde/status/`From<ServerFnError>` mapping and server redaction, plus DB-backed tests for auth/error boundaries; verify every moderation endpoint still rejects non-admin and unauthenticated callers with `AppError::Unauthenticated`/`Forbidden` rather than raw errors.

**Done when:** every server function returns `Result<T, AppError>` and all client call sites consume it; nested error results and API-visible `ServerFnError` are gone; domain/infrastructure mapping, status codes, serde round-trip and redaction are tested; no raw internals or raw `SERVER ERROR`/`Oulah...` copy remain; pagination metadata is consistent; shared/client feature separation remains clean; checks green.

---

### Phase 5 — Dioxus 0.7 frontend idioms, accessibility, modularity and assets

**Goal:** fix real frontend bugs, make UI keyboard/screen-reader usable, reduce needless work, restructure moderation navigation, split large UI files, and replace duplicated UI patterns with canonical shared components without a visual theme redesign.

**Files touched:**
- `src/client/route.rs`, `theme.rs`, `account.rs`, `page_not_found.rs`, `navbar.rs`, `login.rs`, `logout.rs`, `leaderboard.rs`, `history.rs`, `new_game.rs`
- `src/client/moderation.rs` → `src/client/moderation/` submodules (new: hub, users, games, history, sanctions, editor)
- `src/client/components/team_entry.rs`, `page_switcher.rs`, `search_banner.rs`
- `src/client/mod.rs` (`pub mod hooks;`), `src/client/components/mod.rs` (`pub mod <component>;` — declares every component)
- `src/client/hooks/` (new shared debounce/form hooks) or equivalent
- `index.html`, `public/landing.html`, `public/style.css`, `assets/style/main.css`
- `public/fonts/` (self-hosted font files, served statically at `/fonts/...` on both `/` landing and app); `public/manifest.json` (new) with `<link rel="manifest" href="/manifest.json">` or `public/assets/manifest.json` keeping the existing `href`; `assets/icons/` cleanup if unused
- `src/client/components/game_card.rs`, `feedback.rs`, `search_input.rs`, `stat_tile.rs`, `user_badges.rs`, `confirm_action.rs`, `nav_link.rs`, `page_header.rs` (new shared components; exact filenames finalized during implementation)

**Checklist:**

#### 5a — P1 bug fixes & accessibility
- [P1] Fix theme lifecycle: `use_effect` currently calls `init_theme` which reads `theme()`, so every theme change reruns init and registers another `change` listener (`src/client/route.rs:94-96`, `src/client/theme.rs:78-83,105-110`); storage failure resets selection to `System` (`src/client/theme.rs:132-138`). Separate one-time listener setup from reactive application, store/clean up the listener, and keep `leaderboule-theme`, `data-theme`, and `theme-color` in sync across `theme.rs:6,75-76`, `index.html:22-28`, `landing.html:19-25`, `main.css:54`, `public/style.css:24`. Add OS-theme listener to the landing page (`public/landing.html:16-26`).
- [P1] Fix `Account`: remove signal write during render (`src/client/account.rs:29-44`), render a dedicated error state instead of `Management` with empty email (`src/client/account.rs:52-56`), and replace full-page reloads after username/password changes (`src/client/account.rs:19-25,216,297`) with state/router refresh (coherent with 2a keeping the current session on self-service password change).
- [P1] Accessibility: remove `maximum-scale=1.0, user-scalable=no` (`index.html:8`); make player search results keyboard-operable (`src/client/components/team_entry.rs:226-235`); associate labels with login/account/sanction inputs (`src/client/login.rs:56-71`, `src/client/account.rs:234-254,315-335`, `src/client/moderation.rs:519-538`); add `aria-expanded`/`aria-controls`, Escape/focus/backdrop handling to navbar (`src/client/navbar.rs:45-56`); add proper headings on list pages (`src/client/leaderboard.rs:36-41`, `src/client/history.rs:45-48`).
- [P1] Remove the 20 Hz unbounded 404 animation (`src/client/page_not_found.rs:5-18`); replace with CSS animation or bounded state honoring `prefers-reduced-motion`, and avoid showing it as a side effect of non-admin moderation guard (`src/client/moderation.rs:37`).

#### 5b — Shared UI primitives & deduplication
*(Gate: run `dx build --web --release`)*

**Game card & UI element deduplication — one canonical component per repeated pattern:** the goal is to remove duplicate markup and logic rather than merely moving files, so History, Leaderboard, Account and Moderation share the same visual grammar and behavior.

**Pass 1 — primitives (commit separately):**
- [P2] Extract a destructive-action confirmation component with cancel/timeout and add Ban confirmation/hide irrelevant duration (`src/client/moderation.rs:550-556,580-606,862-890,971-994,1280-1301`, duration/kind `src/client/moderation.rs:408-412,527-538`).
- [P2] **Stats:** replace repeated label/value stat markup in `ProfileStats` (`src/client/account.rs:78-119`), leaderboard `UserCard` (`src/client/leaderboard.rs:94-119`), moderation user rows (`src/client/moderation.rs:238-242`) and moderation user detail (`src/client/moderation.rs:322-329`) with a shared stat component (`src/client/components/stat_tile.rs`) supporting icon/value/accent variants; keep layouts page-specific only where the visual hierarchy genuinely differs.
- [P2] **Badges:** extract `RoleBadge`/`StatusBadge`/`EnvAdminBadge` (or one `UserBadges` component) from the duplicated `role_class`/`status_class` helpers and spans (`src/client/moderation.rs:44-57`, `src/client/moderation.rs:227-233,306-313,507-508,612-615`) so colors, labels and accessibility are defined once.
- [P2] **Feedback/error/empty states:** unify `Feedback` (`src/client/moderation.rs:929-936`), form errors (`src/client/account.rs:255-257,336-338`, `src/client/components/team_entry.rs:155-157,216-218`) and page-level errors/loading placeholders (`src/client/login.rs:79-81`, `src/client/new_game.rs:68-70`, `src/client/account.rs:52-54`, `src/client/leaderboard.rs:76-78`, `src/client/history.rs:50-52`, `src/client/navbar.rs:15-25`) into one `Feedback`/`StatusMessage` component (`role="alert"`/`"status"`, canonical French copy) that consumes `AppError`/messages from D3; stop duplicating raw `Oulah... Erreur` / `SERVER ERROR` string concatenation.
- [P2] **Filters, actions and confirmations:** replace copied filter-button markup (`src/client/moderation.rs:130-153`) and sort-menu item markup (`src/client/components/search_banner.rs:57-91`) with shared `FilterButton`/`ActionButton` primitives where semantics match; route all destructive flows (`src/client/moderation.rs:550-556,580-606,862-890,971-994,1280-1301`) through the single `ConfirmAction` component with cancel/timeout and Ban confirmation (existing modularity item), not per-panel copies.

**Pass 2 — compound/shared layout (commit separately):**
- [P2] **Game card & player rows:** extract one shared, domain-neutral `GameCard` into `src/client/components/game_card.rs` unifying `GameCard` (`src/client/history.rs:60-114`) and `GameAdminCard` (`src/client/moderation.rs:961-1052`): shared core props (`won_score`, `lost_score`, `played_at`, `winning_players`, `losing_players` as `username`/`elo_change` rows) plus optional header props/slots (`recorded_by: Option<String>`, `own_elo_change: Option<i64>`, `header_id: Option<String>` or an `extra_meta` slot) and shared player-row CSS with page-specific extras kept outside, so no `src/api/db.rs` DTO change is needed and History retains its personal Elo badge (`src/client/history.rs:69-83`). Keep moderation mutations/actions (`Modifier`/`Supprimer`, `src/client/moderation.rs:1006-1023`) and delete confirmation/feedback outside the presentational card via action/footer props or slots. Unify the duplicated player + Elo-change rows currently rendered as `players-entry`/`players-elo-change` (`src/client/history.rs:85-109`) versus `moderation-chip`/`chip-elo` (`src/client/moderation.rs:1025-1047`) behind one shared player-row/chip component and one set of CSS classes; remove dead commented `won`/`lost` markup at `src/client/history.rs:88,101`.
- [P2] **Search + debounce:** extract a shared `SearchInput` plus a `use_debounced_search` hook and use it in `SearchBanner` (`src/client/components/search_banner.rs:18-39`), `TeamEntry` (`src/client/components/team_entry.rs:94-145`), moderation user search (`src/client/moderation.rs:81-94,120-128`) and moderation games search (`src/client/moderation.rs:1068-1081,1102-1109`). This removes the four copied 300 ms `TimeoutFuture` blocks and keeps clear-button/aria-label behavior consistent.
- [P2] **Navigation and headers:** extract `NavLink` from the five repeated `Link` blocks in `Navbar` (`src/client/navbar.rs:60-103`) and a shared `PageHeader`/moderation header plus refresh icon button from the repeated headers (`src/client/moderation.rs:98-117,1086-1100,1306-1313`), so the moderation pages and (in 5c) the new hub/users/history pages share one structure.
- [P2] **Completion bar / non-goals:** after each extraction, delete the superseded component, markup and CSS classes (e.g. the history versus moderation player classes in `assets/style/main.css:711-718,1858-1884`) so only one canonical implementation remains; reuse existing good precedents (`TeamEntry` shared between NewGame and moderation, `src/client/components/team_entry.rs:1-4,20-36`; `PageSwitcher`, `src/client/components/page_switcher.rs:1-32`; inline icons, `src/client/components/icons.rs`). Do not introduce generic layout frameworks or a visual redesign; keep shared styles in `assets/style/main.css` and verify visual coherence across History, Leaderboard, Account and Moderation.

#### 5c — Moderation router hub (IA overhaul)
> **Review gate:** Run `rust-reviewer` + `dioxus-ux-reviewer` + `security-auditor` after this session because it adds admin-only routes enforced by `src/server/auth.rs:263-279`.

- [P2] Add `Route::ModerationUsers` (`/moderation/users`) and `Route::ModerationHistory` (`/moderation/history`, moderation audit history, not player `/history` in `src/client/history.rs:14-33`); update `title()` and `is_admin_only()` (`src/client/route.rs:37-44,48-61,77-85`) and keep server-side `Route::from_str`/`is_admin_only` enforcement working (`src/server/auth.rs:263-279`); keep `/moderation/games` (`Route::ModerationGames`, `src/client/moderation.rs:1054-1122`), `/moderation/users/:user_id`, and `/moderation/games/:game_id` unchanged.
- [P2] Centralize `AdminOnly` in a shared moderation layout where practical (currently `AdminOnly` wraps each page separately, `src/client/moderation.rs:31-42,66,1057,1168`).
- [P2] Make `/moderation` a zero-fetch 3-choice hub (`Éditeur de parties (Voir les parties)`, `Liste des utilisateurs`, `Historique`), changing it from “user list with audit history below” (`src/client/moderation.rs:63-174`, `RecentAudit` at `src/client/moderation.rs:168-171,248-280`); move user list/search/filter to `/moderation/users` (`src/client/moderation.rs:120-217`) and `RecentAudit` to `/moderation/history` (`src/client/moderation.rs:248-280`). The hub must not fetch user or audit data until a destination is opened.
- [P2] Change user inspector back link (`src/client/moderation.rs:302`) to `Route::ModerationUsers` with label `← Retour aux utilisateurs`; keep `Navbar` moderation link (`src/client/navbar.rs:84–92`) pointing to `Route::Moderation` (the hub); keep games/editor back links returning to their parent pages (`src/client/moderation.rs:1085` → `Route::Moderation` hub, `:1185` and `:1305` → `Route::ModerationGames`).

#### 5d — Moderation split, async UX & form/pagination polish
- [P2] Modularity: split the now-separated hub/users/games/history/sanctions/editor code in `src/client/moderation.rs` into modules and wire shared primitives from 5b.
- [P2] Share username/password form patterns (`src/client/account.rs:199-278,280-359`).
- [P2] Async UX: avoid full-list Suspense flicker on search/sort/page/refresh (`src/client/leaderboard.rs:37-40,58-64`, `src/client/history.rs:21-25,37-40`, `src/client/moderation.rs:157-166`); make route-param futures reactive (`src/client/moderation.rs:291-297,1173-1177`); share `get_access` result between Navbar and `AdminOnly` (`src/client/navbar.rs:14`, `src/client/moderation.rs:33`); add `role="alert"`/`"status"` and render errors from `AppError` via the shared Feedback/StatusMessage with canonical French copy (`src/client/navbar.rs:18`, `leaderboard.rs:77`, `history.rs:51`, `login.rs:31`, `new_game.rs:68-70`, `logout.rs:12-18`, `moderation.rs:254-279`).
- [P2] Pagination/validation UX: pass `total` and per-page `page_size` props from Phase 4 page metadata to `PageSwitcher` to disable Next on last/out-of-range pages (`src/client/components/page_switcher.rs:4-31`, `src/client/leaderboard.rs:43-46`, `src/client/history.rs:27-30`, `src/client/moderation.rs:203,1149`); add ARIA selected/expanded state to sort/filter controls (`src/client/components/search_banner.rs:41-92`, `src/client/moderation.rs:130-153`); make NewGame validation match server/editor rules (`src/client/new_game.rs:13-17`, `src/client/components/team_entry.rs:43,70`, `src/client/moderation.rs:1229-1255`, `src/server/elo.rs:62-94`).

#### 5e — Assets, performance, CSS & French copy
*(Gate: run `dx build --web --release`)*
- [P2] Assets/performance: replace external Google Fonts `@import` (`assets/style/main.css:17`, `public/style.css:5`) with self-hosted/subset/preloaded used weights under `public/fonts/` (font files served statically at `/fonts/...` on both `/` landing and app); fix the manifest links (`index.html:13`, `public/landing.html:12`) either with `public/manifest.json` and `href="/manifest.json"` or with `public/assets/manifest.json` keeping the existing `href`; remove unused `assets/icons/*.svg` if not referenced (19 files; `AGENTS.md:57`); reduce avoidable full-struct clones (`src/client/leaderboard.rs:73`, `src/client/moderation.rs:333-350`, `src/client/components/team_entry.rs:212,253`); simplify duplicate `new_game` loading state (`src/client/new_game.rs:21-27`) and login loading race (`src/client/login.rs:20`).
- [P3] CSS maintainability: clean unused tokens (`assets/style/main.css:59,96,110`), magic values/duplicate media blocks, safe-area top padding (`assets/style/main.css:280-304,354`); fix French copy/branding inconsistencies (e.g. `src/client/login.rs:40,45,47,52`, `src/client/logout.rs:18`, `src/client/account.rs:87,160`, `src/client/moderation.rs:124,522`, `src/client/route.rs:53`). Do not rewrite the stylesheet wholesale.

**Risk / rollback:** Medium; split into component-sized commits. Revert per component.

**Verification:**
```bash
cargo check --all-targets
cargo check --target wasm32-unknown-unknown --no-default-features --features web
cargo clippy --all-targets
cargo test --no-default-features --features server
cargo fmt --all -- --check
dx check --web
dx build --web --release
```
Manual browser checks: keyboard-only player selection and forms, pinch zoom, theme switch + OS theme change + reload persistence, no duplicate listener effects, slow-network loading states, mobile sidebar, no 404 manifest request, 404 page idle CPU, moderation hub navigation (`/moderation` → users/games/history) and back links, visual comparison of card/stat/badge/search/feedback patterns across History, Leaderboard, Account and Moderation.

**Done when:** P1 bugs fixed; theme listener no longer leaks/resets; Account has no render-time write; 404 loop gone; zoom enabled; keyboard can operate player picker; labels/nav semantics improved; moderation split compiles; `/moderation` is a router hub with three destinations (User List `/moderation/users`, Game editor `/moderation/games`, moderation History `/moderation/history`) and the hub performs no user/audit queries; moderation audit history is no longer rendered under the user list; canonical shared components replace duplicated `GameCard`/`GameAdminCard`, player-row/chip, stat, badge, search/debounce, feedback, confirm-action, nav-link and moderation-header markup, with page-specific logic kept outside presentational components and superseded CSS removed; manifest 404 resolved; no Google Fonts `@import` and self-hosted fonts load (`/fonts/...` on landing and app); `PageSwitcher` receives `total` and per-page `page_size` props and disables Next on last/out-of-range pages; all checks/bundle green.

---

### Phase 6 — Build, deploy, CI and documentation hardening

**Goal:** reproducible/safe image and deployment, complete CI gates, security headers/healthchecks, and accurate docs.

**Files touched:**
- `.gitlab-ci.yml`, `Dockerfile`, `.dockerignore`
- `docker-compose.yml`, `compose-infra.yaml`
- `Cargo.toml`, `Cargo.lock` (if dependencies change)
- `README.md`, `AGENTS.md`, `.env.example`
- `src/main.rs` (security headers, health route), `src/server/mod.rs` (health helper if needed)

**Checklist:**

#### 6a — CI, Docker, immutable deploys, headers & readiness
> **Review gate:** Run `rust-reviewer` + `security-auditor` after this session because it touches container hardening, CSP/security headers, and image pinning.

- [P1] CI finalization: MR + default checks from Phase 0 (including the D8 `cargo fmt --all -- --check` gate and ephemeral `postgres:17-alpine` DB test job) plus dependency/image security audit (`cargo audit`, Trivy/Grype/SBOM); build Docker on MR without pushing if runner permits; push only default branch with immutable `$CI_COMMIT_SHORT_SHA` + `latest` alias; keep registry cache and retain deployed/rollback SHA tags (`.gitlab-ci.yml:1-29`).
- [P1] Docker safety: preserve steps 9–12 and final grep assertions (`Dockerfile:48-72`); add runtime assertions for `public/landing.html` and `public/style.css` because missing landing silently returns 200 fallback (`src/main.rs:40-46`); pin base images by digest and pin/verify the `cargo-binstall` installer instead of `curl | bash` from `main` (`Dockerfile:10,24,79`); correct misleading “Debian 13.6” comments; verify whether `libssl-dev`/`libssl3` are still needed (`Dockerfile:18,84`) given `runtime-tokio-rustls` (`Cargo.toml:29`); expand `.dockerignore` to exclude compose/CI/docs copied by `COPY . .` (`Dockerfile:61`, `.dockerignore:1-8`); add `HEALTHCHECK`/compose healthcheck.
- [P1] Production compose: implement locked D9 immutable SHA pinning — `compose-infra.yaml` uses `registry.gitlab.com/sia-insa-lyon/va/petanque-insa-club:${IMAGE_TAG:?...}` with required-variable syntax, no `:latest` reference, and `pull_policy: always`, while the deployment workflow updates `IMAGE_TAG` to the successful default-branch `$CI_COMMIT_SHORT_SHA` and rolls back by restoring the previous SHA (`compose-infra.yaml:6-7`, `.gitlab-ci.yml:25-26`); reject empty/`latest` values; use required-variable syntax for secrets/DB vars and verify/retain the `PUBLIC_ORIGIN=https://${HOST}` wiring for the D7 Origin/Host check introduced in Phase 2 (`compose-infra.yaml:17-24`, `docker-compose.yml:9-12,31-34`); add healthchecks and container hardening (`read_only`, `cap_drop`, `no-new-privileges`, resource limits) where compatible (`compose-infra.yaml:5-31`); consider binding dev Postgres to `127.0.0.1` or documenting exposure (`docker-compose.yml:12`).
- [P2] Security headers middleware in `src/main.rs:50-53`: CSP, `X-Content-Type-Options`, `Referrer-Policy`, `Permissions-Policy`, frame-ancestors; handle inline theme scripts via hashes or external files (`index.html:16-30`, `public/landing.html:13-27`); HSTS at Traefik if TLS terminates there.
- [P2] Add `/healthz`/readiness route checking DB connectivity after eager initialization (D2), with a minimal liveness/readiness split if practical; readiness must report ready only after startup initialization/migrations completed, must not leak internals, and must not trigger lazy DB initialization.

#### 6b — Dependency hygiene & final documentation sync
- [P2] Dependency hygiene: move `reqwest` to non-wasm target dependencies (`Cargo.toml:11`; used only in `src/server/helloasso.rs:55`, `src/server/auth.rs:25`); narrow `tokio` from `features = ["full"]` (`Cargo.toml:34`) after checking usage; align duplicate `reqwest`/`gloo-timers`/`tower-http` versions where feasible (`Cargo.lock:1756,1768,3083,3127,4261,4288`). Keep Dioxus pin (`Cargo.toml:10`), Docker CLI pin (`Dockerfile:13`), and `strip = "debuginfo"` (`Cargo.toml:51`).
- [P2] Documentation: update `AGENTS.md:48-49` (remove the persisted DB role-sync statement and the Helloasso `unwrap()` panic/slugs warning; dev compose now forwards all four vars), `AGENTS.md:12,36` (tests include auth and new DB tests; D8 `TEST_DATABASE_URL` DB test gating, ephemeral `postgres:17-alpine` CI service, rustfmt baseline and `.git-blame-ignore-revs`), `README.md:27-33` (migrations/eager startup and D5 runtime override), document the locked D1 migration module (`migrations/*.sql`, production baseline-marking, checksums/advisory lock, forward-only changes, no `init.sql` runtime bootstrap), eager fail-fast startup (D2: DB init before serving, non-zero exit on failure, no lazy init/retry; `AGENTS.md:42-45`), locked D4 admin password reset (one-time temporary password returned to admin, forced first-login definitive password change, no email verification, accepted residual first-login Helloasso email-trust risk), locked D5 `ADMIN_EMAILS` semantics (runtime admin override read at startup, never persisted into `users.role`, removal revokes override on restart, persisted admin rows stay until manually demoted, env protection lifted on removal, legacy synced rows treated as persisted admins), locked D6 email case normalization (canonical trim/lowercase at boundaries, legacy rows normalized in `0002`, unique `lower(email)` index, legacy data confirmed duplicate-free, case-insensitive lookup/Helloasso matching), and locked D7 semantics (no app/edge rate limiting—accepted unthrottled login/password/Helloasso risk—single instance behind Traefik, Origin/Host validation using `PUBLIC_ORIGIN`, password max length before Argon2, `PUBLIC_ORIGIN` env in deployment docs), CI stages (`AGENTS.md:66`), production env (`README.md:12-25` omits `HOST`, `POSTGRES_HOST` and `PUBLIC_ORIGIN` (plus `POSTGRES_USER`/`POSTGRES_PASSWORD`/`POSTGRES_DB` already listed); note `TZ` is fixed to `Europe/Paris` in `compose-infra.yaml`), D9 image-tag workflow (`IMAGE_TAG` required variable set to `$CI_COMMIT_SHORT_SHA` by the deployment workflow, `latest` alias only, no fallback to `latest`, deterministic rollback by restoring previous SHA, SHA tag retention), and `.env.example`.

**Risk / rollback:** Low–Medium. Config/docs revert easily; immutable D9 SHA tags pinned through `IMAGE_TAG` give deterministic deployment rollback by restoring the previous variable value.

**Verification:**
```bash
cargo check --all-targets
cargo check --target wasm32-unknown-unknown --no-default-features --features web
cargo clippy --all-targets
cargo test --no-default-features --features server
cargo fmt --all -- --check
dx check --web
dx build --web --release
docker compose -f compose-infra.yaml config   # with required env vars set
! docker compose -f compose-infra.yaml config # expected failure when a required env var is unset/empty
# CI / local image build:
docker buildx build --platform linux/amd64 .
cargo audit
```
Staging smoke: verify `docker compose -f compose-infra.yaml config` succeeds with required env vars set and fails (`! docker compose -f compose-infra.yaml config`) when `IMAGE_TAG` is unset/empty while referencing no `:latest` image, deploy a pinned `$CI_COMMIT_SHORT_SHA` via the deployment workflow's `IMAGE_TAG` variable, verify `docker compose -f compose-infra.yaml config` confirms the `PUBLIC_ORIGIN` wiring introduced in Phase 2, verify startup exits non-zero before serving when DB is unavailable (D2), verify healthcheck/readiness after eager initialization, security headers, landing asset present, login/moderation flows, and rollback by restoring the previous SHA `IMAGE_TAG` variable value and recreating the container.

**Done when:** all 6a/6b items are complete; MR and default pipelines run all checks (including `cargo fmt --all -- --check` and D8 ephemeral Postgres service DB tests) and the `cargo audit` security audit; image build is reproducible with pinned bases/installer and preserved dummy-cleanup/grep safety; production compose requires an explicit immutable SHA `IMAGE_TAG` updated by the deployment workflow with no `:latest` fallback, retains the `PUBLIC_ORIGIN` wiring from Phase 2, and rollback via restoring the previous SHA is verified; healthchecks and headers present; docs match actual commands/env; `AGENTS.md` updated; all checks green.
