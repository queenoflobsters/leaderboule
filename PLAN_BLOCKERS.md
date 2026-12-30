## 1. Verdict

**`BLOCKED`** — The plan is close in structure and D1–D9 coverage, but cannot be committed as-is: Phase 0's own CI non-skip guard fails every pipeline until Phase 3, and later phases contain compile-breaking partial migrations, non-atomic migration bookkeeping, and production baseline-verification traps. All issues below have small, localized plan-text fixes (no scope or architecture changes needed).

---

## 2. Findings

### Blocker

#### B1 — D8 non-skip CI guard fails Phases 0–2; DB test timing contradicts D4/D5 and Phase 1 bootstrap tests
- **Locations:** D8 L147–149 (`L148` non-skip guard, `L149` "actual DB integration tests land in Phase 3", `L147` includes D4 DB tests); Phase 0 `L210`, `L225`; Phase 1 `L245`; Phase 2 `L302`, `L308–313`, `L316`; D4 `L111`; Phase 3 `L379`; Phase 4 `L414`. Repo refs: D8 isolation runner only exists from 3a.
- **Issue:** Phase 0 enables a CI job that must **fail if zero DB tests execute** (`L210`, `L225`), while DB tests are forbidden until Phase 3 (`L210`, D8 `L149`) and `Done when` demands a green baseline. Contradictions at the feature level:
  - Phase 1 `L245` requires an automated "bootstrap failure" startup test, which needs a reachable PostgreSQL to fail DDL against — impossible as a pure unit test, yet Phase 1 `Verification` (`L250–256`) has no `TEST_DATABASE_URL`.
  - Phase 2 requires automated D4 reset/rotation lifecycle, session revocation, and D5 non-persistence tests (`L302`, `L316`, D4 `L111`; D8 `L147` explicitly classifies D4 tests as DB-backed under `TEST_DATABASE_URL`), while D4 DB tests are also listed in Phase 3 `L379` and Phase 2 has no `TEST_DATABASE_URL` command.
- **Minimal exact fix:**
  1. Keep D8's non-skip rule (`L148`) intact; in Phase 0 add a `TEST_DATABASE_URL`-gated `SELECT 1` SeaORM connectivity smoke test (plain connection, no D1 runner) and update `L210`/`L225` so the guard passes in CI from Phase 0 while local `cargo test` skips cleanly when unset.
  2. Amend D8 `L149` and Phase 0 `L210` to: "Phase 0 lands DB smoke test + service job; feature DB integration tests run under `TEST_DATABASE_URL` as their code lands (Phase 1 bootstrap failure, Phase 2 D4/D5, Phase 3 D1/D6/concurrency)"; remove the duplicate D4 lifecycle test obligation from Phase 3 `L379` (keep only transaction/concurrency stress there if desired).
  3. Add `TEST_DATABASE_URL=... cargo test --no-default-features --features server` to Phase 1, 2, and 4 `Verification` blocks (`L250`, `L308`, `L407`). Note D1-runner isolation (`D8 L148`) applies once D1 lands; pre-3a DB tests use isolated databases/schemas.

#### B2 — D3 omits Dioxus 0.7.10's mandatory `AsStatusCode` impl and leaves status/error mapping ambiguous
- **Locations:** D3 `L73` (trait list), `L74–76` (`InvalidCredentials` 401 vs `Unauthenticated` 401), `L84–86` (signatures, `details`, `From<ServerFnError>`); Phase 2a `L281`.
- **Issue:** Spot-checked `dioxus-fullstack-0.7.10`:
  - `MakeAxumError<E>` requires `E: AsStatusCode + From<ServerFnError> + Serialize + DeserializeOwned + Display` (`src/magic.rs:665–689`). D3's trait list never names `AsStatusCode` ("status-code mapping" as an inherent method will **not compile** on `#[server]` returning `Result<T, AppError>`).
  - Exact wire path (`magic.rs:674–679`, `279–308`, `355–380`): server returns HTTP status + JSON `ErrorPayload { code, message: err.to_string(), data: Some(err) }`; client parses non-2xx bodies into `ServerFnError::ServerError { code, message, details: err.data }`, then `decode_client_err` runs `serde_json::from_value::<E>(details)` (falling back to `E::from(Deserialization)` on mismatch; transport `RequestError` becomes `ServerFnError::Request`).
  - `From<ServerFnError>` "401 mapped by status" cannot choose between `InvalidCredentials` and `Unauthenticated` (both 401); mapping arbitrary middleware 403/404 `message` text into `Forbidden { message }` can also inject non-canonical strings (e.g. `"HTTP 403: ..."`).
  - `AsStatusCode` and `StatusCode` are publicly reachable on both wasm and server via `dioxus::fullstack::AsStatusCode` and `dioxus::fullstack::StatusCode` (`dioxus::prelude` also exports `StatusCode`).
- **Minimal exact fix:** In D3 `L73`, replace "status-code mapping" with `impl dioxus::fullstack::AsStatusCode for AppError` (`as_status_code(&self) -> dioxus::fullstack::StatusCode`). In `L85–86` specify the `ErrorPayload.data` → `ServerFnError::details` path and exact `From<ServerFnError>` rules: `Request(_)`/`StreamError` → `Network`; `ServerError { code: 401, details: None, .. }` → `Unauthenticated` (`InvalidCredentials` only constructed explicitly); `403/404` without `details` → fixed canonical French `Forbidden`/`NotFound` (never copy framework `message`); `details` present are already deserialized to `AppError` by Dioxus.

#### B3 — 3a migration row inserted after commit + session advisory lock not pinned to one connection
- **Locations:** 3a `L340` ("apply each pending migration in its own transaction and insert its row only after commit; ... session advisory lock"); D1 `L42–45`, `L50`.
- **Issue:**
  - Committing DDL and inserting `schema_migrations` afterward leaves a crash window where `0001`/`0002` DDL is committed but unrecorded; next boot replays non-idempotent DDL (`0002` plain `CREATE UNIQUE INDEX`) → SQL error → D2 eager startup exits non-zero → container restart loop on production.
  - Session-level `pg_advisory_lock` belongs to one PostgreSQL connection. With SeaORM's pool, locking via a pooled query and running migration transactions via pool calls can use different connections (lock ineffective and/or leaked into the pool).
- **Minimal exact fix:** Rewrite 3a `L340`: "Run on a single pinned connection from the pool: acquire session advisory lock on that connection; for each pending migration, begin a transaction on that same connection, apply DDL **and insert its `schema_migrations` row in the same transaction**, then commit; unlock on that same connection via guard/before return (close connection on error). Create `schema_migrations` and insert the `0001` baseline-mark row in one transaction."

#### B4 — D4 `must_change_password` bootstrap skips existing DBs; 3a baseline check aborts DBs that skipped Phase 2
- **Locations:** 2b `L294`; 3a `L330`, `L341`; D1 `L46`; D4 `L111`. Repo refs: `src/server/db.rs:97–99` (`if already_initialized { return; }`), `src/init.sql:103–108`.
- **Issue:**
  - In 2b, adding the `ALTER TABLE` "to the legacy eager bootstrap" risks placing it inside `ensure_schema` after `db.rs:97`'s early return (which runs only when `users` is absent), so existing DBs never receive the column — and `user_cred::Entity` selecting `must_change_password` then fails on every query.
  - Even if 2b is coded correctly, D9 allows production `IMAGE_TAG` to advance straight from pre-Phase-2 to Phase 3 without Phase 2 ever booting against prod. 3a `L341` then requires `must_change_password` during baseline verification while **skipping `0001` DDL replay** (`0001` has the column, baseline-marked DB gets nothing) and aborts startup → production crash loop on an unmodified existing DB.
- **Minimal exact fix:**
  1. In 2b `L294`, state `ALTER TABLE user_creds ADD COLUMN IF NOT EXISTS ...` executes unconditionally on **every** startup (outside/after `if already_initialized { return; }`), in the same commit as the entity field, before serving traffic.
  2. In 3a `L341` (and D1 `L46`), have the baseline-marking transaction execute `ALTER TABLE user_creds ADD COLUMN IF NOT EXISTS must_change_password BOOLEAN NOT NULL DEFAULT FALSE` (idempotent no-op post-Phase-2) **before** full baseline verification and before marking `0001` applied, so pre-Phase-2 and post-Phase-2 production DBs both converge to `0001_baseline.sql`.

#### B5 — Phase 2a `db_err` → `AppError` change breaks compilation of unmigrated `ServerFnError` modules
- **Locations:** 2a `L281` (change `src/server/db.rs:118–120` to `AppError`; "Phase 4 completes every remaining server function"); Phase 4 `L392`, `L398`, `L416`. Repo refs: `db_err` used by ~60 `.map_err` sites in `db.rs`, `access.rs`, `audit.rs`, `auth.rs`, `moderation.rs`, all typed `Result<_, ServerFnError>` until Phase 4; `src/api/db.rs` also stays `ServerFnError` until Phase 4.
- **Issue:** Changing `db_err` to return `AppError` in 2a makes `.map_err(db_err)` inside `Result<_, ServerFnError>` functions fail type-checking, and `?` from them into `api/db.rs` still expects `ServerFnError` (no `From<AppError> for ServerFnError` is specified). Migrating all those helpers and `src/api/db.rs` in 2a contradicts "Phase 4 completes every remaining server function".
- **Minimal exact fix:** In 2a `L281`, change the bullet to: "Keep `db::db_err` returning `ServerFnError` in 2a; in `src/server/error.rs` implement server-side `From<DbErr>`/`From<reqwest::Error>` (and `From<ServerFnError> for AppError`) and sanitize at the `src/api/auth.rs` and `src/api/moderation.rs` boundaries (`AppError::Internal` drops source strings). Change `db_err` and remaining `db.rs`/`api/db.rs` signatures in Phase 4 (`L398`)."

---

### High

#### H1 — Missing `cargo fmt --all -- --check` in Phases 1–6; wrong compose file checked; conditional audit gates
- **Locations:** D8 `L150` (local verification checklist gate); Phase 0 `L207–208`, `L222`; Phase 1 `L250–256`; Phase 2 `L307–314`; Phase 3 `L369–378`; Phase 4 `L407–414`; Phase 5 `L475–482`; Phase 6 `L520–533`, `L535` (`Done when` security audits mandatory).
- **Issue:**
  - `cargo fmt --all -- --check` is absent from every `Verification` block after Phase 0 despite D8 `L150`. `dx check --web` is also missing in Phases 1, 2, 3, 6 although Phase 0 CI runs it on every MR.
  - Phase 2 `L314` and Phase 6 `L526`, `L533` rely on plain `docker compose config` to confirm `compose-infra.yaml` (`PUBLIC_ORIGIN`, `IMAGE_TAG`) — plain `docker compose config` reads **`docker-compose.yml` only**, never `compose-infra.yaml`.
  - Phase 4 prose (`L414`) requires DB-backed tests but `Verification` block lacks the `TEST_DATABASE_URL` run.
  - Phase 6 `Verification` has `# if adopted:` running **both** `cargo audit` and `cargo deny check` (`L529–531`), while 6a `L506` says "`cargo audit` or `cargo deny`" and `Done when` (`L535`) makes security audits mandatory.
- **Minimal exact fix:**
  1. Add `cargo fmt --all -- --check` to `Verification` in Phases 1–6 and `dx check --web` to Phases 1, 2, 3, 6.
  2. Use `docker compose -f compose-infra.yaml config` (with required env vars set) wherever verifying prod compose (`L314`, `L526`, `L533`), plus expected-failure checks `! docker compose -f compose-infra.yaml config` for unset/empty vars.
  3. Pick one audit tool in 6a `L506` (e.g. `cargo deny check` or `cargo audit`) and put that single command unconditionally in Phase 6 `Verification` (remove `# if adopted:` and the other tool).
  4. Add `dx build --web --release` to the 5b sub-phase gate (5b deletes/renames CSS classes at `L444`, `L451`; `dx build` is currently only explicitly gated on 5e `L468`).

#### H2 — Phase 1 eager startup exit/tests mechanics and `.env` interference; pre-D3 `ServiceUnavailable` reference
- **Locations:** D2 `L59–63`, `L66`; Phase 1 `L233–237` (Files touched), `L240`, `L241`, `L245`, `L250–257`, `L259`. Repo refs: `src/main.rs:25–55`; `dioxus-server-0.7.10/src/launch.rs:140–162`; `.env` contains `DATABASE_URL` and all Helloasso keys.
- **Issue:**
  - `dioxus::serve` binds `TcpListener` **before** awaiting the router closure and calls `.unwrap()` on the closure's `Result` (`launch.rs:140–147, 159–162`). Returning `Err` from that closure panics (and with release `panic = "abort"` aborts) — violating Phase 1 `L245`'s "exits non-zero ... without panicking". `fn main()` is also synchronous and needs a tokio runtime context for async DB init.
  - `dotenvy::dotenv()` (moved before logger by `L244`) loads `./.env`, which defines `DATABASE_URL`. Running tests/smoke from repo root with `DATABASE_URL` unset still gets `.env`'s URL. Process-exit tests also need an integration test target (`tests/`, `CARGO_BIN_EXE_leaderboule`) with an isolated `PORT` — `tests/` is missing from Phase 1 `Files touched`.
  - `L241` says all `db::get().await` callers propagate errors, but `session::get_from_db` (`auth.rs:103` returns `Option`) and `log_activity_best_effort` (`audit.rs:69` returns `()`) cannot `?` errors.
  - `L240` and `L257` use backticked `` `ServiceUnavailable` ``, which is an `AppError` variant not introduced until 2a.
- **Minimal exact fix:**
  1. Specify eager init runs before returning router via an explicit `async fn run_server_startup() -> Result<(), ...>` invoked in a tokio runtime / `dioxus::serve` callback wrapper that on `Err` logs the sanitized cause and calls `std::process::exit(1)` (never returns `Err` to Dioxus's `.unwrap()` and never panics). Add `db::init()` to connect/migrate/set `DB` OnceCell; `db::get()` becomes a non-lazy `Result` lookup. `get_from_db`/`log_activity_best_effort` handle `Err` with safe `None`/warn-log fallback (startup guarantees init succeeded before serving).
  2. Add `tests/` (subprocess integration tests) to Phase 1 `Files touched`; specify tests and smoke run with cwd in a temp directory without `.env` (or controlled `dotenv` override) and DB-down tested via an unused loopback port override.
  3. Replace `` `ServiceUnavailable` `` in Phase 1 `L240`/`L257` with "user-safe HTTP 503 `ServerFnError` (mapped to `AppError::ServiceUnavailable` in 2a)". Note manual unknown-email login smoke calls real Helloasso (`AGENTS.md:37`) and must never run in automated tests.

#### H3 — 3a intermediate-commit ordering hazard for `email = normalized` lookups vs `0002` data rewrite
- **Locations:** 3a `L344–347`; D6 `L128–130`; D1 `L48`; D2 eager migration-before-serving (`L59–60`). Repo ref: `src/server/db.rs:131–137` currently queries `email = input`.
- **Issue:** D6 uses index-friendly `email = normalized` (relying on stored values already lowercased, not `WHERE lower(email) = ...`). Under D9 CI pushes `$CI_COMMIT_SHORT_SHA` for default-branch pipelines (including non-squash fast-forward merges producing one pipeline per commit), an intermediate default-branch commit SHA is a deployable `IMAGE_TAG`. If app-side `email = normalized` lookup lands in a commit **before** the `0002` data normalization commit, existing mixed-case DB rows become unfindable at login on that SHA.
- **Minimal exact fix:** Add explicit commit-order constraint to 3a (`L339`/`L347`): "Commit A lands D1 runner + `0002` data/index migration (old exact lookup still finds existing rows for existing casing; migrations complete before serving). Commit B lands `normalize_email` and switches boundary/lookup queries to `email = normalized`. Never deploy a commit where `email = normalized` lookup runs before `0002` has normalized stored rows."

#### H4 — 5c runs file split before 5d creates hub/routes; 5d edits `src/client/moderation.rs` after it was removed
- **Locations:** Phase 5 `Files touched` `L426`; 5b `L450`; 5c `L453–457` (`L454`); 5d `L459–465` (`L462`, `L463`, `L464`, `L465`).
- **Issue:**
  - 5c splits `src/client/moderation.rs` into `hub/users/games/history/sanctions/editor` modules and `Files touched` marks `src/client/moderation.rs` replaced by `src/client/moderation/`, **before** 5d creates `Route::ModerationUsers` (`/moderation/users`), `Route::ModerationHistory` (`/moderation/history`), and the hub. In 5c, separate user-list and audit-history destinations have nowhere to render except still inside `/moderation`, and then 5d moves them again.
  - 5d `L462–465` cites `src/client/moderation.rs:63-174, 120-217, 248-280, 302, 1054-1122, ...` — a file 5c already deleted/split (violates the no-stale-path rule and `Files touched` consistency).
  - 5b `L450` also refers to "the new moderation hub/users/games/history pages" before they exist.
- **Minimal exact fix:** Swap the 5c and 5d blocks (rename router-hub block `5c` placed before modular split `5d`, renumbered `5d — Moderation split, async UX & form/pagination polish`). No external cross-references to labels `5c`/`5d` exist elsewhere in the file (verified by grep); keep `wire shared primitives from 5b` (5b still precedes both). Then 5c does the IA/hub/routes on `src/client/moderation.rs` (so all `src/client/moderation.rs` line refs are valid) and 5d splits already-separated hub/users/games/history/editor into modules. Also change 5b `L450` wording to "so the moderation pages and (in 5c) the new hub/users/history pages share one structure".

#### H5 — D9 `latest` rejection cannot be done by `${IMAGE_TAG:?}`; deployment workflow mechanism unspecified
- **Locations:** D9 `L156`, `L158–160`; 6a `L508`; Phase 6 `Files touched` `L493–499`; Phase 6 `Verification` `L533`; `Done when` `L535`. Repo refs: `.gitlab-ci.yml:1–29` (only `build-and-push` with `docker:27-cli`, default-branch only; no deploy job); `compose-infra.yaml` external Traefik host/networks.
- **Issue:**
  - `${IMAGE_TAG:?...}` fails **only** when unset/empty. `IMAGE_TAG=latest docker compose -f compose-infra.yaml config` succeeds, directly contradicting `L533` "verify `compose-infra.yaml` fails when `IMAGE_TAG` is unset/`latest`" and `L533` staging check.
  - No deployment workflow exists in repo. It is undefined where `IMAGE_TAG` lives (GitLab CI/CD project variable vs host `.env`/environment vs external deploy platform) and how setting it reaches the external host running `compose-infra.yaml` and recreates the container. Updating a GitLab CI/CD variable alone does not change env on a remote compose host.
- **Minimal exact fix:**
  1. Specify the concrete deploy mechanism (e.g., add a GitLab CI `deploy` job/stage over SSH to the production host, or name the external deploy system and where its config lives) that writes/exports `IMAGE_TAG` on the host running `compose-infra.yaml`, validates `^[0-9a-f]{7,40}$` (rejecting `latest`/non-SHA), and runs `docker compose -f compose-infra.yaml pull && docker compose -f compose-infra.yaml up -d --force-recreate`; define rollback as running the same host deploy script with the previous SHA (`IMAGE_TAG=<prev_sha>`). Add any new deploy script/workflow file to Phase 6 `Files touched`.
  2. In `L533` test unset/empty `IMAGE_TAG` via failing `docker compose -f compose-infra.yaml config`, and test `latest` rejection against the deploy script guard (not compose interpolation). In D9 `L158` verify `:?` support in `podman-compose` before claiming it for podman, or scope the `:?` assertion to `docker compose`.

#### H6 — Phase 0 CI test job image/system deps, Postgres service env vars, and D8 runner hedge
- **Locations:** D8 `L147` ("where the runner is confirmed to support service containers"), `L148`; Phase 0 `L207`, `L208`, `L210`. Repo refs: `.gitlab-ci.yml:11–12` already uses `services: docker:27-dind`; `postgres:17-alpine` fails to start without `POSTGRES_PASSWORD`/`POSTGRES_USER` setup; `Dockerfile:16–21` installs build deps.
- **Issue:**
  - D8 `L147` still hedges runner service-container support as unconfirmed while Phase 0 `L210` asserts "(the runner supports service containers)". (Current `docker:27-dind` service is strong evidence, but the plan states both.)
  - `TEST_DATABASE_URL` alone is insufficient for a `postgres:17-alpine` service: service variables `POSTGRES_USER`, `POSTGRES_PASSWORD`, `POSTGRES_DB` (or `POSTGRES_HOST_AUTH_METHOD=trust`) must be set and match the URL host alias (`postgres`) and database.
  - CI `test` job (`cargo check`, clippy, server tests, `dx check`, dioxus-cli 0.7.10 install) has no specified job `image` or system packages. Slim Rust images lack the C linker/compiler needed to build proc-macros/build scripts, wasm target isn't preinstalled in default `rust` image, and `dx` needs caching or binstall time.
  - Within Phase 0's own checklist, `L207` (CI job with `cargo fmt --all -- --check`) is listed **above** `L208` (do formatting baseline first and enable fmt gate afterward).
- **Minimal exact fix:** Replace D8 `L147`'s conditional clause with "in GitLab CI on a service-container-capable runner (verified by the Phase 0 smoke test before requiring the job)". In Phase 0 `L207`/`L210`, specify job `image` (e.g. non-slim `rust` image or project base image with `build-essential`, `pkg-config`, `wasm32-unknown-unknown` target, pinned `dioxus-cli 0.7.10` and CI cache), explicit `services: - name: postgres:17-alpine; alias: postgres`, `variables: POSTGRES_USER/POSTGRES_PASSWORD/POSTGRES_DB` matching `TEST_DATABASE_URL=postgres://user:pass@postgres:5432/db`, and `pg_isready`/TCP readiness loop before tests. Move bullet `L208` (formatting baseline) above `L207` so top-to-bottom execution never enables the fmt gate on unformatted code.

---

### Medium

#### M1 — D4 `login` outcome type, rotation endpoint session/concurrency contract, and log kinds unspecified
- **Locations:** D4 `L108`; D3 `L73–84` (closed 10-variant `AppError`, no nested `Result<Result<...>>`); 2b `L295–296`; Phase 2 `Verification` `L314`. Repo refs: `src/init.sql:118–124` `activity_logs.kind` CHECK; `src/server/moderation.rs:78–88` `activity_label`.
- **Issue:** "Distinct password-change-required outcome" can be misimplemented as an `AppError` variant (violating D3's closed set) or nested `Result` (violating D3 `L84`). Also, temp-password login creates **no session**, so the completion endpoint cannot rely on `session::get_from_extension()` (how `change_password` authenticates today). Concurrent completion requests reusing one temp password must be serialized at row/transaction level. `password_changed`/`login` belong in `activity_logs` via `log_activity` (so `activity_label` renders them) while `reset_password` goes to `audit_logs`.
- **Minimal exact fix:** Add to 2b `L296`: "`login` returns `Result<LoginOutcome, AppError>` with shared `LoginOutcome { Success, PasswordChangeRequired }` in `src/api/auth.rs` (no new `AppError` variant, no nested `Result`). Completion server fn `complete_password_change(email, temporary_password, new_password) -> Result<(), AppError>` is session-independent (Origin/Host checked per D7) and in one transaction locks `user_creds` `FOR UPDATE`, re-verifies temp hash + `must_change_password == true` and calls `verify_password_validity` (including max length), updates hash + clears flag + revokes sessions + creates session, and logs `password_changed`/`login` via `log_activity` (`activity_logs.kind` allowed values) — with `reset_password` audit in `audit_logs`." Also state self-reset UI holds a blocking modal with the temp password, then navigates to `Route::Login` on acknowledgment (session already revoked server-side).

#### M2 — D7 risk documentation phase contradiction and missing docs file in Phase 2 `Files touched`
- **Locations:** D7 `L137` ("document that acceptance explicitly (Phase 6)"); 2a `L283`; 2b `L297`; Phase 2 `Files touched` `L267–274`; Phase 2 `Done when` `L316`; 6b `L514`.
- **Issue:** D7 assigns risk documentation to Phase 6, while 2a, 2b, and Phase 2 `Done when` require both residual risks explicitly documented in Phase 2 — yet Phase 2 `Files touched` lists no `README.md`, `AGENTS.md`, or docs file to edit.
- **Minimal exact fix:** Keep documentation at Phase 2 landing: add `README.md` (and `AGENTS.md`, per M16) to Phase 2 `Files touched`; specify "document in `README.md` security/operations notes" in `L283` and `L297`; change D7 `L137` `(Phase 6)` to `(documented in Phase 2, finalized in Phase 6b)`.

#### M3 — Pagination `Page<T>` shape left undecided and `list_games` total fix duplicated with 3b
- **Locations:** Phase 4 `Files touched` `L391` ("new if `Page<T>` adopted"); Phase 4 `L400` ("`Page<T> { items, page, total }` (or `has_more`) ... fix `list_games` total"); 3b `L356`, Phase 3 `L379` (`list_games` out-of-range total test); 5c `L457`; Phase 4 `Done when` `L416`; `PageSwitcher` `src/client/components/page_switcher.rs:4–31`.
- **Issue:** Leftover option A/B (`(or has_more)`, `if Page<T>`) conflicts with Phase 3b/3 tests that already require `total` for `list_games`, and `Done when` requires consistent pagination metadata. `fix list_games total` is specified twice (3b and 4). `Page<T> { items, page, total }` also omits `page_size`, and `PageSwitcher` only takes `current_page` today while page sizes differ (8, 5, 20, 12).
- **Minimal exact fix:** Lock one shape in Phase 4 `L391` and `L400`: `Page<T> { items: Vec<T>, page: u64, total: u64 }` in `src/api/pagination.rs` (removing `if Page<T> adopted` and `(or has_more)`; replacing `ModerationUserPage`/`ModerationGamePage` or mapping them explicitly). In `L400` change "fix `list_games` total" to "expose the 3b-fixed `list_games` total through `Page<T>` and add `total` counts for leaderboard/history". In 5c `L457` state pass `total` and per-page `page_size` props to `PageSwitcher` to disable Next on last/out-of-range pages, and add Next-disable to Phase 5 `Done when` (`L485`).

#### M4 — 3b `update_game` "reuse `verify_game`" is already done; removing lines 776–787 can drop `won_score > lost_score`
- **Locations:** 3b `L355` ("Reuse `elo::verify_game` in `update_game`; remove duplicated validation (`src/server/moderation.rs:776-809` vs `src/server/elo.rs:62-94`)"). Repo refs: `src/server/moderation.rs:776–809` (`verify_game` **already called** at `:807`); `src/server/elo.rs:62–94` (checks `left_score != right_score` and `max >= 3`, **not** `left_score > right_score`); `src/init.sql:77` (`won_score > lost_score` CHECK).
- **Issue:** `verify_game` is already reused. Lines 776–787 duplicate max>13/max<3 checks only partially; deleting `won_score <= lost_score` (`:779–784`) or `won_score < 3` without preserving the winner>loser invariant lets invalid `won_score < lost_score` inputs pass `verify_game` and hit the PostgreSQL CHECK constraint as a 500 `DbErr` instead of a domain validation error.
- **Minimal exact fix:** Rewrite 3b `L355`: "Keep `won_score > lost_score` and `won_score >= 3` domain checks in `update_game` (`moderation.rs:779–787`); remove only the checks already covered by `elo::verify_game` (max score > 13 and duplicate players, since `verify_game` is already called at `:807` and checks team sizes/emptiness/max ≥ 3 given `won_score > lost_score`)." (Keeps Elo math frozen.)

#### M5 — 3a/3b references to `src/init.sql` after 3a deletes it; `list_users` index direction mismatch
- **Locations:** D1 `L46` ("per `src/init.sql`"); 3a `L341` ("per `src/init.sql`"); Phase 3 `Files touched` `L330` (`src/init.sql` removed); 3b `L359` (`src/init.sql:101`); 3a `L346` (`users(member_since, username)`). Repo ref: `src/server/moderation.rs:134–135` `order_by_desc(MemberSince).order_by_asc(Username)`.
- **Issue:** D1/3a/3b reference `src/init.sql` at runtime/verification points after 3a deletes that file. Also plain `users(member_since, username)` (ASC/ASC) does not match mixed `ORDER BY member_since DESC, username ASC`. In 3b `L359`, opportunistic deletion on access for **presented** expired cookies already exists (`auth.rs:131–137`), and `src/init.sql:101` is only the index.
- **Minimal exact fix:** Change `L46` and `L341` "per `src/init.sql`" to "per `migrations/0001_baseline.sql`". Change 3b `L359` citation to "`sessions_expires_at_idx` (now in `migrations/0001_baseline.sql`) and `src/server/auth.rs:131–137`" and clarify cleanup deletes expired sessions **not** presented via cookies (spawn one periodic task from DB init in `db.rs` with a fixed interval const, handling `db::get()` `Err` without panic). Change 3a `L346` index to `users(member_since DESC, username ASC)` matching `moderation.rs:134–135`.

#### M6 — 3b `pg_trgm` / leaderboard `unless benchmarked` undecided items lack migration file and test criteria
- **Locations:** 3b `L358` ("consider `pg_trgm` ... only if `EXPLAIN` ... proves need", "Keep global rank ... unless benchmarked otherwise"); Phase 3 `Files touched` `L325` (only `0001`, `0002`); D1 `L50` (never edit applied migrations); Phase 3 `Done when` `L381`.
- **Issue:** `consider ... only if` and `unless benchmarked` leave query semantics/indexes undecided mid-implementation, with no benchmark threshold in `Verification`. If adopted after 3a has applied `0002`, putting indexes into `0002` violates D1 immutability; new `0003` migration file is absent from `Files touched` and `pg_trgm` requires `CREATE EXTENSION IF NOT EXISTS pg_trgm`.
- **Minimal exact fix:** Either remove the conditional `pg_trgm`/leaderboard-CTE churn from Phase 3 scope (leave leaderboard CTE untouched and keep `L356` fixes), or specify one concrete outcome: run `EXPLAIN ANALYZE` on a seeded throwaway DB before `L358`, and if `pg_trgm` is adopted create `migrations/0003_pg_trgm.sql` (`CREATE EXTENSION IF NOT EXISTS pg_trgm;` + GIN indexes, listed in `L325` `Files touched`) — never edit `0002` and never change leaderboard rank semantics (Non-Goal minimalism).

#### M7 — Phase 3 `Done when` "no raw SQL ... in logs" contradicts D3 source-error logging and 3c `sqlx_logging`
- **Locations:** Phase 3 `Done when` `L381` ("no raw SQL/PII in logs"); 3c `L362`, `L364` ("revisit `sqlx_logging(false)`"); D3 `L88–89` (log source `DbErr` details server-side, never put raw SQL/DbErr in `AppError`/HTTP response).
- **Issue:** D3 explicitly mandates logging server-side source details (which include `DbErr`/database error context), and 3c suggests revisiting `sqlx_logging(false)` (turning query-text logging on emits raw SQL statements). `Done when` forbids "no raw SQL ... in logs", creating contradictory acceptance criteria and mislabeling a wire-sanitization rule as a log rule. Also 3c is labeled "zero behavior change" (`L362`) — enabling SQL logging changes log output (header says "+ logging", acceptable if stated).
- **Minimal exact fix:** Change Phase 3 `Done when` `L381` clause to: "no raw SQL/`DbErr`/SQLSTATE internals in client-facing `AppError`/HTTP responses, and logs contain structured operation context + source error details with no secrets or PII (emails/passwords/tokens)". In 3c `L364` state explicitly whether `sqlx_logging(false)` stays off (recommended, matching no-query-text log noise) or only per-query timing/context at debug without bind parameters.

#### M8 — Migration checksum stability, connection/search_path isolation for D8 tests, and pool config `Files touched`
- **Locations:** D1 `L45`; 3a `L340` (checksums, runner); D8 `L148` (schema per test via production runner); Phase 3 `Files touched` `L324–332`, `L331` (`test_support.rs`); 3a `L348` (pool config). Repo refs: `src/server/db.rs:84` hardcodes `to_regclass('public.users')`; `Cargo.toml` lacks direct `sha2`/`digest` dependency (present only transitively in `Cargo.lock`); SeaORM `ConnectOptions` has `statement_timeout` (`sea-orm-2.0.4/src/database/mod.rs:469`).
- **Issue:**
  - Persisted checksums across binary upgrades need a **stable** hash; `std::hash::DefaultHasher` is not guaranteed stable across Rust releases and would cause false checksum-drift startup aborts. Using `sha2` directly requires adding it to `Cargo.toml` (not in Phase 3 `Files touched`).
  - Schema-per-test isolation (`D8 L148`) breaks if the runner hardcodes `public.users` (as `db.rs:84` does today) or uses global `db::get()` instead of running on an explicit test connection/`search_path`.
  - 3a `L348` adds env-driven pool settings + config tests, but `src/server/config.rs` (the config module from Phase 1) and `.env.example` are missing from Phase 3 `Files touched`. Also 3c moving query fns out of `db.rs` into `games.rs`/`leaderboard.rs` requires updating callers in `src/api/db.rs` unless `db.rs` keeps `pub use` re-exports (`src/api/db.rs` absent from Phase 3 `Files touched`).
- **Minimal exact fix:**
  1. Specify stable SHA-256 checksums via `sha2` added to `Cargo.toml`; add `Cargo.toml` and `Cargo.lock` to Phase 3 `Files touched`.
  2. Specify migration runner signature takes an explicit `&DatabaseConnection` (or `&impl ConnectionTrait` where transactions allow, i.e. a pinned `&DatabaseConnection` session) and uses search-path-relative `to_regclass('users')` (never `'public.users'`); clarify `TEST_DATABASE_URL` points to an existing admin/base DB used by the harness to create isolated test DBs (or schemas with per-test `search_path` set on every connection in the test pool). Also clarify `test_support.rs` gating: `src/server/test_support.rs` with `#[cfg(test)] mod test_support;` in `src/server/mod.rs` (specify `cfg(test)` in `mod.rs` since module is only compiled under `cargo test`, while integration `tests/` cannot access `#[cfg(test)]` modules — use unit tests inside `src` or put DB integration tests in `tests/` with non-`cfg(test)` `cfg(feature="server")` support helper).
  3. Add `src/server/config.rs` and `.env.example` to Phase 3 `Files touched` for pool env vars; in 3c `L363` either keep `pub use` re-exports in `db.rs` or add `src/api/db.rs` to Phase 3 `Files touched`.

> Note on M8 item 2's `test_support.rs`: Phase 3 `Files touched` lists `src/server/test_support.rs` (`cfg(test)`). DB tests calling `db` private helpers can be unit tests inside `src/` under `#[cfg(test)]` (where `#[cfg(test)] mod test_support;` works), or integration tests in `tests/` which cannot import from a binary-only crate (`src/main.rs` binary crate has no `src/lib.rs` — integration tests in `tests/` can only spawn the binary or duplicate helpers, they cannot `use leaderboule::...`). This is important:
- **Binary-only crate constraint for DB tests:** `Cargo.toml` has only `src/main.rs` (no `src/lib.rs`). Integration tests in `tests/` **cannot import** `src/server/*` functions; therefore D4/D6/concurrency/query DB tests calling internal functions must live as `#[cfg(test)]` unit tests inside `src/` (gated at runtime on `TEST_DATABASE_URL`), using `src/server/test_support.rs` (`#[cfg(test)] mod test_support;`). Meanwhile the Phase 1 **startup process-exit** tests (`H2`) *can* live in `tests/` because they only spawn `env!("CARGO_BIN_EXE_leaderboule")` and assert exit codes. Add this clarification to M8's fix (and `tests/` for Phase 1 subprocess tests only).

#### M9 — Missing module-declaration files and asset paths in `Files touched` (Phases 2–5)
- **Locations:**
  - Phase 2 `Files touched` `L267–274` and 2a `L281` (`src/api/error.rs` new — `src/api/mod.rs` not listed).
  - Phase 3 `Files touched` `L324–332` (`src/api/validation.rs` new — `src/api/mod.rs` not listed).
  - Phase 4 `Files touched` `L389–393` (`src/api/pagination.rs` new — `src/api/mod.rs` not listed).
  - Phase 5 `Files touched` `L427–431` (new `src/client/hooks/` and ~8 new component files — `src/client/mod.rs` and `src/client/components/mod.rs` not listed; repo `src/client/components/mod.rs` explicitly declares every component).
  - 5e `L469` self-hosted fonts (`L429–430` lack a font asset directory) and `L430` `public/manifest.json` vs `index.html:13`/`public/landing.html:12` `href="/assets/manifest.json"` (Dioxus `serve_dir_cached` at `dioxus-server-0.7.10/src/server.rs:418–426` serves `public/manifest.json` at `/manifest.json`, not `/assets/manifest.json`).
- **Minimal exact fix:**
  1. Add `src/api/mod.rs` to Phase 2, 3, and 4 `Files touched` (`pub mod error;`, `pub mod validation;`, `pub mod pagination;`).
  2. Add `src/client/mod.rs` and `src/client/components/mod.rs` to Phase 5 `Files touched` (`pub mod hooks;`, `pub mod <component>;`).
  3. For 5e specify self-hosted font files in `public/fonts/` (served statically at `/fonts/...` on both `/` landing and app; add `public/fonts/` to Phase 5 `Files touched` and add "no Google Fonts `@import` / self-hosted fonts load" to Phase 5 `Done when` `L485`), and specify either `public/manifest.json` with `<link rel="manifest" href="/manifest.json">` or `public/assets/manifest.json` keeping the existing `href`.

#### M10 — Phase 6a CSP WASM evaluation, middleware layer order, missing HTML `Files touched`, and runtime `HEALTHCHECK` binary
- **Locations:** 6a `L507` (HEALTHCHECK), `L509` (security headers/CSP); Phase 6 `Files touched` `L493–499` (missing `index.html`, `public/landing.html`); `src/main.rs:50–53`; `Dockerfile:82–86`. Repo spot-check: built release `target/dx/leaderboule/release/web/public/index.html:35` loads WASM via **external** `<script type="module" src=...>` (only the theme script is inline); `main.rs:52–53` adds `.route("/", ...)` **after** `.layer(...)`.
- **Issue:**
  - A CSP `script-src` restricting scripts breaks WebAssembly compilation in Chromium/Firefox unless `'wasm-unsafe-eval'` is allowed in `script-src`. Strict CSP also breaks landing (`/`) if headers middleware `.layer(...)` is applied before `.route("/", get(serve_landing))` (Axum layers only wrap routes registered before them, as visible with `server_auth_guard` at `main.rs:52–53`).
  - 6a touches `index.html` and `public/landing.html` (`L509` hashes/external scripts) but neither is in Phase 6 `Files touched` (nor any new external JS file under `public/`).
  - `Dockerfile` runtime stage installs `ca-certificates` and `libssl3` only — **no `curl` or `wget`** — so a `HEALTHCHECK CMD curl -f http://localhost:8080/healthz` marks every container permanently unhealthy, breaking compose healthchecks/deploys.
- **Minimal exact fix:**
  1. In 6a `L509`, state `script-src 'self' 'wasm-unsafe-eval' 'sha256-...'` (computed over exact inline theme script bytes, or move both theme scripts to `/theme-init.js` under `public/` loaded before paint), verify styles/scripts in staging browser smoke, and add headers middleware `.layer(...)` **last** (after `.route("/", ...)` and `/healthz` routes).
  2. Add `index.html`, `public/landing.html` (and `public/theme-init.js` if externalizing scripts) to Phase 6 `Files touched`.
  3. In 6a `L507`, specify healthcheck uses an HTTP client present in runtime stage (e.g. add `curl` to `Dockerfile` runtime `apt-get install` at `L82–85`, or an explicit `bash` `/dev/tcp` HTTP probe) hitting `/healthz`.

#### M11 — Undeclared Cargo crates for D4 RNG and D7 tests; pure Helloasso tests without network
- **Locations:** 2b `L295` (random temp password from OS randomness); D7 `L141` / Phase 2 `L314` (password tests "proving Argon2 is not called", middleware tests); D6 `L131` / Phase 3 `L379` ("Helloasso matching ... case-insensitive", "Helloasso comparison casing"); Phase 2 `Files touched` `L267–274`. Repo refs: `Cargo.toml:9–37` has no `rand` or direct `getrandom` or `tower` (`uuid` has `v4`); `aggregate_payers` (`helloasso.rs:221`) is a pure private method on `HelloassoResponse`.
- **Issue:** Writing `getrandom::getrandom` or `rand::rng()` directly fails to compile (transitive-only crates aren't linkable without `Cargo.toml` changes). "Proving Argon2 is not called" and Axum `Next` middleware tests invite flaky timing tests or adding `tower` dev-deps. "Helloasso matching" tests must not hit the live Helloasso API (`AGENTS.md:37` rule).
- **Minimal exact fix:**
  1. In 2b `L295`, specify generating temp passwords from `Uuid::new_v4()` OS-random values (e.g. concatenated hex of 2 UUIDv4s → 256 hex chars > max 128; use one UUIDv4 without hyphens + 2nd UUIDv4 truncated to ≤ 64 chars, or 2 base62/hex 32-byte chunks totaling ≤ 128 chars — e.g. `format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())` = 64 hex chars, 244 bits entropy, ≤ 128 length, satisfies min 8 and max 128 without new deps).
  2. In D7 `L141`, specify: factor pure `check_origin_host(method, headers, origin_config)` tested by unit tests (placed **first** in `server_auth_guard` before DB/session/moderation work so Origin 403 isn't masked by moderation 403 and tests need no DB/`Next`); test password max rejection via pure `verify_password_validity` returning `Err` before `create_hash` call site (no timing assertion); add pure unit tests on `aggregate_payers`/`HelloassoResponse` for D6 casing with zero network/Helloasso calls. (If any direct crate or `tower` is nonetheless used, add `Cargo.toml`/`Cargo.lock` to Phase 2 `Files touched`.)

#### M12 — 2a session revocation on password change conflicts with 5a removing full-page reload
- **Locations:** 2a `L280` ("Revoke existing sessions on password change"); 5a `L437` ("replace full-page reloads after username/password changes ... with state/router refresh"); Phase 5 `Done when` `L485`. Repo ref: `src/client/account.rs:19–25`, `account.rs:292–297`.
- **Issue:** If password change revokes **all** sessions including the caller's current one, after 5a removes the full-page reload the user stays on `/account` holding a dead session cookie (next API call fails/redirects unexpectedly). If instead the current session is kept, state refresh works.
- **Minimal exact fix:** In 2a `L280`, specify: "self-service password change revokes **other** sessions for the user (`user_id = ? AND id != current_session_id`) while keeping the current session (D4 admin reset/rotation still revokes all sessions unconditionally)". Then 5a `L437` state refresh after password change is coherent with keeping the session.

#### M13 — 5b unified `GameCard` header assumes fields History's DTO does not have
- **Locations:** 5b `L444` ("unifying `GameCard` ... and `GameAdminCard` ... score/time/recorded-by header ... one set of CSS classes"); `src/api/db.rs:87–94` (`GameSearchItem` has `elo_change`, `won_score`, `lost_score`, `won_players`, `lost_players`, `played_at` — **no** `id`, `recorded_by`); `src/client/history.rs:69–83` (History banner shows personal `elo_change` badge instead of recorded-by); `src/client/moderation.rs:999–1004` (admin shows `recorded_by` + `#id`).
- **Issue:** Unifying one header with `recorded-by` and one CSS class set without DTO props either forces a `src/api/db.rs`/`src/server/db.rs` SQL/DTO change (neither in Phase 5 `Files touched`) or silently drops History's personal Elo-delta badge and `recorded_by` mismatch.
- **Minimal exact fix:** In 5b `L444`, specify `GameCard` props use shared core (`won_score`, `lost_score`, `played_at`, `winning_players`, `losing_players` as `username`/`elo_change` rows) plus optional header props/slots (`recorded_by: Option<String>`, `own_elo_change: Option<i64>`, `header_id: Option<String>` or an `extra_meta` slot) and shared player-row CSS with page-specific extras kept outside, so no `src/api/db.rs` DTO change is needed and History retains its personal Elo badge.

#### M14 — 5d back-link line citations point mostly to non-inspector links
- **Locations:** 5d `L465` ("Update Navbar and back links (`src/client/navbar.rs:84-92`, `src/client/moderation.rs:302,1085,1185,1305`) so the user inspector returns to `/moderation/users`"). Repo refs: `moderation.rs:302` user inspector back link (`to: Route::Moderation`, text "← Retour à la modération"); `:1085` games list back link ("← Retour à la modération"); `:1185` game editor error back link (`Route::ModerationGames`); `:1305` game editor success back link (`Route::ModerationGames`); `navbar.rs:84–92` Navbar moderation link to `Route::Moderation`.
- **Issue:** Only `:302` is the user inspector back link. Changing all cited links to `ModerationUsers` would mispoint game-editor "Retour aux parties" and games-list back links to the user list; changing Navbar's `Route::Moderation` target removes the sidebar link to the new hub itself.
- **Minimal exact fix:** Rewrite `L465`: "Change user inspector back link (`src/client/moderation.rs:302`) to `Route::ModerationUsers` with label `← Retour aux utilisateurs`; keep `Navbar` moderation link (`src/client/navbar.rs:84–92`) pointing to `Route::Moderation` (the hub); keep games/editor back links returning to their parent pages (`:1085` → `Route::Moderation` hub, `:1185` and `:1305` → `Route::ModerationGames`)."

#### M15 — `PUBLIC_ORIGIN` required-explicit vs dev default and multi-origin Host/Origin authority semantics
- **Locations:** D7 `L139` ("Load an explicit public origin ... validate it at startup"); 2a `L284` ("`PUBLIC_ORIGIN` (optional comma-separated allowed origins; production ..., dev default `http://localhost:8080`)"); 2a `L286` ("as needed"); D7 `L141`. Repo refs: existing `.env` has no `PUBLIC_ORIGIN`; README documents `APP_PORT=8081` custom ports; `src/server/auth.rs:221–284` middleware order.
- **Issue:** Unclear whether `PUBLIC_ORIGIN` is required or silently defaults to `localhost` in all builds (defaulting to localhost in prod if env missing would break all mutations while passing startup). For multiple comma-separated origins, Host matching rule against "the configured expected host" is undefined, and comparing URL strings directly fails on trailing slashes/default ports (e.g. `Host: localhost:8080` vs origin string with trailing `/`).
- **Minimal exact fix:** State in D7 `L139` and 2a `L284`: "`PUBLIC_ORIGIN` is required and startup-fail-fast in release/production unless an explicit non-default config is provided; in local debug/dev (`dx serve`) it defaults to `http://localhost:8080` only when unset (and must be set to `http://localhost:${APP_PORT}` when `APP_PORT != 8080`). Parse each comma-separated entry to normalized `(scheme, host, effective_port)`; a state-changing `/api/*` request passes iff `Origin` parses to an allowed `(scheme, host, port)` tuple AND `Host` header resolves to the same allowed host:port authority (default ports 80/443 normalized); reject on missing/unparseable/mismatched values before DB lookups."

#### M16 — `AGENTS.md`/`README.md` drift during Phases 1–5 and inaccurate 6b doc targets
- **Locations:** Phase 0 `L203`, `L208`; Phase 1 `L233–237`; Phase 2 `L267–274`; Phase 3 `L324–332` (`L330` removes `src/init.sql`); Phase 6 `Files touched` `L497` (`.env.example (if not added in Phase 1)`), `L498` (`rust-toolchain.toml` orphan entry); 6b `L514`, `L515`. Repo refs: `AGENTS.md:48` (env admins synced to DB at init/login), `AGENTS.md:49` (Helloasso `unwrap()` panics), `AGENTS.md:42–45` (lazy `init.sql`), `AGENTS.md:66` (no CI test stage); `README.md:27–33` (`src/init.sql` created at first access, admin sync semantics); `compose-infra.yaml:28` (`TZ: Europe/Paris` **hardcoded**, not env-required).
- **Issue:**
  - `AGENTS.md` is updated only in Phase 0 (fmt/tests only) and Phase 6b, so Phases 1–5 Build sessions read false invariants: Phase 0 leaves `AGENTS.md:66` ("no test stage") false; Phase 1 leaves `:49` (`unwrap` panic/slugs) false; Phase 2 leaves `:48` (DB role sync) false; Phase 3 deletes `src/init.sql` while `AGENTS.md:42–45` and `README.md:27–28` tell agents to edit `src/init.sql` and reset DB volume.
  - 6b `L514` mentions fixing `AGENTS.md:49` only for slugs (missing the `unwrap()` panic claim), omits `AGENTS.md:48` from line refs, omits `README.md:27–33` (`init.sql`/lazy bootstrap text), and falsely calls `TZ` "required by `compose-infra.yaml`" (it is hardcoded `TZ: Europe/Paris`).
  - `.env.example` is guaranteed added in Phase 1 (`L237`, `L243`), making `L497` "(if not added in Phase 1)" stale; `rust-toolchain.toml` (`L498`) has no corresponding checklist item anywhere (and pinning the builder image digest in 6a already pins container Rust). Optional `ELO_SYSTEM.md` edit (`L514`) has `ELO_SYSTEM.md` missing from `Files touched` and is unrelated to Phase 6 goals. 6b `L515` "if desired" item conflicts with `Done when` "all 6a/6b items are complete".
- **Minimal exact fix:**
  1. Add a standing rule at Section 4 `L181`: "Each phase updates the `AGENTS.md`/`README.md` lines its changes invalidate in the same phase commit; 6b does final sync." Add `AGENTS.md` to Phase 1, 2, 3 `Files touched` (`README.md` already in Phase 2 per M2; add `README.md` to Phase 3 for `README.md:27–33`). In Phase 0 `L208` also update `AGENTS.md:66` CI claim.
  2. Fix 6b `L514`: explicitly cite `AGENTS.md:48–49` (remove both DB-sync and Helloasso `unwrap` panic statements), `README.md:27–33` (migrations/eager startup and D5 runtime override), and replace "`HOST`, `POSTGRES_HOST`, `TZ`, `PUBLIC_ORIGIN` required by `compose-infra.yaml`" with "`HOST`, `POSTGRES_HOST` and `PUBLIC_ORIGIN` (plus `POSTGRES_USER`/`POSTGRES_PASSWORD`/`POSTGRES_DB` already listed); note `TZ` is fixed to `Europe/Paris` in `compose-infra.yaml`".
  3. Remove `(if not added in Phase 1)` from `L497`, remove `rust-toolchain.toml` from `L498`, delete `optionally correct ELO_SYSTEM.md:387 complexity note` from `L514` (or add `ELO_SYSTEM.md` to `Files touched`), and drop the `if desired` cache-mount bullet `L515` (or make it an explicit non-checklist note).

#### M17 — Oversized sub-phases for a single focused Build session
- **Locations:**
  - Phase 2 `2a` `L278–288` (logging + session semantics/logout + full D3 AppError foundation and migration of 2 API modules & 4 client files + D7 config/CSRF/password-max/compose + username validation on 3 paths + pagination/search bounds — no review gate on 2a itself).
  - Phase 2 `2b` `L290–302` (entire D4 credential lifecycle + schema/bootstrap + UI and entire D5 `ADMIN_EMAILS` override refactor + tests in one session).
  - 5b `L441–451` (7 parallel extraction workstreams creating ~10 components/hooks across ~10 client files plus CSS dedup in one sub-phase).
- **Issue:** 2a and 2b are each multi-day cross-cutting changes, and bundling D4 with D5 means one failed review blocks two independent subsystems; `Files touched` and review-gate notes treat each sub-phase as one session. (User rule 7 asks to flag only clear sizing risks with minimal split.)
- **Minimal exact fix:**
  1. Split Phase 2 into four sequential sub-phases (D7 middleware writes HTTP 403 directly and does not depend on `AppError`, so it can go before or with `2b`):
     - `2a` — logging/session hardening + D7 boundary (password max in `verify_password_validity`) + username/pagination bounds (`L279–280`, `L282–288`; fix `L285` to say max length lives in `verify_password_validity` and is inherited by D4 rotation once `2c` adds it).
     - `2b` — `AppError` foundation + auth/moderation endpoint migration (`L281`).
     - `2c` — D4 temporary-password reset & rotation (current D4 half of `L293–297`).
     - `2d` — D5 `ADMIN_EMAILS` override (current D5 block `L298–302`), moving `is_env_admin`/config parsing pieces cleanly into `2d` (note D6 `normalize_email` shared helper still arrives in 3a).
     Update `L314` and `L316` references from `2a`/`2b` to the new labels (and place the D4/D5 review gate after `2c`/`2d` or run it on each). Phase 2 `Files touched` (`src/init.sql` used in `2c`) is unchanged in aggregate.
  2. Split 5b into two ordered passes: `5b` part 1 primitives (`ConfirmAction`, `Feedback`/`StatusMessage`, `StatTile`, `UserBadges` — `L442`, `L445–446`, `L448–449`) and part 2 compound/shared layout (`GameCard` + player rows, `SearchInput`+debounce, `NavLink`/`PageHeader` — `L443–444`, `L447`, `L450–451`), either as explicit `5b1`/`5b2` sub-headings or two named commit milestones in `5b` (keeping `5b` label for cross-refs from Section 1 `L29` and 5d `L454` intact — simplest is keep single `5b` heading with two explicit sequential checklist groups committed separately).

---

### Low

#### L1 — Double `##` heading under Section 2
- **Locations:** `L33` `## 2. Architectural Decisions`, `L34` `## Locked Positions` (immediately adjacent, no blank line; D1–D9 are `###`).
- **Issue:** Two sibling H2s for one numbered section; D1–D9 (`###`) sit under `Locked Positions` (`##`) instead of Section 2. Phase sections under `## 4.` use correct `###` → `####` depths.
- **Minimal exact fix:** Delete line 34 `## Locked Positions` (D1–D9 headings already carry `### D#` and `(LOCKED)`), leaving a blank line after `## 2. Architectural Decisions`.

#### L2 — Phase 4 feature-separation bullet literally forbids cfg-gated SeaORM in `src/api/types.rs`
- **Locations:** Phase 4 `L401` ("no SeaORM/tokio/argon2/reqwest imports in `src/api/`"); `src/api/types.rs:5–6`, `11–18`, `44–49` (existing `#[cfg(feature = "server")]` / `cfg_attr` SeaORM derives).
- **Issue:** Taken as a literal grep audit, `src/api/types.rs` fails despite SeaORM being compiled out on wasm (`server` feature off). Phase 4 `Files touched` includes `src/api/types.rs`, so an implementer might needlessly churn shared `UserRole`/`UserStatus` derives (and AGENTS invariant allows feature-gated server code, not unguarded imports).
- **Minimal exact fix:** In `L401` append: "Existing `#[cfg(feature = \"server\")]`/`cfg_attr` SeaORM derives on shared enums in `src/api/types.rs` are allowed (never compiled on wasm); unguarded server-only imports are forbidden."

#### L3 — Phase 4 `[P3]` vague cleanup bullet has no verifiable target
- **Locations:** Phase 4 `L402` ("Clean up stale comments/duplicate DTO helpers where they obscure contracts; avoid churning ID types unless required").
- **Issue:** No named items and conditional "unless required" phrasing; `Done when` cannot verify it, though `Done when` doesn't explicitly reference P3s (unlike Phase 6's `all 6a/6b items`).
- **Minimal exact fix:** Drop `L402` or name the specific stale comments/DTO helpers to remove; keep ID types unchanged.

---

### Spot-checks verified clean (no findings)
- **Dioxus/build invariants:** `=0.7.10` pin, CLI `0.7.10`, `strip = "debuginfo"`, `panic = "abort"` (plan removes panic paths rather than changing profile), Dockerfile steps 9–12/grep assertions explicitly preserved; single `assets/style/main.css` stylesheet rule respected (5b `L451` explicitly forbids per-component CSS); 3-place `theme-color` + `--color-bg` hexes match (`#fff6e7`/`#1a1a1c` in `theme.rs:75–76`, `main.css:54`, `public/style.css:24` `--landing-bg`, `index.html:27`, `landing.html:24`); inline SVG `currentColor` untouched and `assets/icons/` has exactly 19 unreferenced files; `src_txt/` never touched; Elo math untouched.
- **Schema/DB facts:** `games_lost`/`win_ratio` generated and `users_sync_best_elo` trigger verified (`init.sql:16–22, 56–66`); `users_email_unique` and `users_email_lower_unique_idx` naming consistent; `activity_logs` allowed kinds include `password_changed` and `login` (`init.sql:120,123`); `SeaORM ConnectOptions` has `max/min_connections`, `acquire_timeout`, `idle_timeout`, `max_lifetime`, and `statement_timeout` (`sea-orm-2.0.4/src/database/mod.rs:310–469`); Cargo.lock contains no `openssl-sys`/`native-tls` (only rustls), and Dockerfile bundle layout places `public/landing.html` and `public/style.css` at `/usr/local/app/public/` next to `/usr/local/app/server` (6a build-time `test -f /app/dist/public/...` assertions are valid).
- **Route guards & 5d server flow:** `src/server/auth.rs:263–279` evaluates `Route::from_str(&path).is_admin_only()`, which dynamically picks up `ModerationUsers` and `ModerationHistory` once `route.rs:is_admin_only()` is updated — **no `src/server/auth.rs` edit required** (its omission from 5d `Files touched` is correct). Default `#[server]` prefix is `/api` and HTTP method POST, so D7 `/api/*` state-changing middleware coverage reaches all server functions, and `moderation_*` fn names match `/api/moderation...` prefix guard.
- **Unit test counts:** exactly 13 tests in `src/server/elo.rs` and 2 in `src/server/auth.rs` = 15 (Section 1 / Phase 0 accurate). `Cargo.lock` duplicate-version line refs in 6b `L513` spot-checked exact.

---

## 3. Final Go/No-Go Checklist (exact edits before committing `MODERNIZATION_PLAN.md`)

Apply these edits to `MODERNIZATION_PLAN.md` in document order, then commit and launch Phase 0:

1. **D1 / D4 / D8 / D9 decisions (Sections 1–2):**
   - [ ] **D1 `L46`:** change `per src/init.sql` → `per migrations/0001_baseline.sql` (and baseline-mark transaction includes idempotent `ALTER ... must_change_password IF NOT EXISTS` before verification — B4).
   - [ ] **D3 `L73`, `L85–86`:** add explicit `impl dioxus::fullstack::AsStatusCode` (`dioxus::fullstack::StatusCode`), exact `ErrorPayload.data` → client `details` round-trip, `401→Unauthenticated` when `details` is absent (`InvalidCredentials` direct-only), `Network` for `Request`/`StreamError`, and canonical French `Forbidden`/`NotFound` messages rather than arbitrary framework `message` (B2).
   - [ ] **D7 `L137`:** change risk doc `(Phase 6)` → `(documented in Phase 2, synced in Phase 6b)` (M2).
   - [ ] **D7 `L139`:** clarify `PUBLIC_ORIGIN` required/fail-fast in prod, localhost default only in local debug when unset, normalized `(scheme, host, port)` allowlist and `Host` authority equality (M15).
   - [ ] **D8 `L147`, `L149`:** remove runner hedge (verify via Phase 0 smoke), include D5/auth DB tests in `TEST_DATABASE_URL` scope, and state Phase 0 DB smoke test + per-phase DB integration tests landing when their code lands (Phases 1/2/3), not all deferred to Phase 3 (B1, H6).
   - [ ] **D9 `L158–160`:** define concrete deployment host/workflow mechanism for setting `IMAGE_TAG` and recreating containers, SHA regex validation outside compose `:?` syntax (rejecting `latest`), and rollback execution path (H5).
   - [ ] **Section 2 headings `L33–34`:** remove duplicate `## Locked Positions` (L1).

2. **Section 4 global rule & Phase 0:**
   - [ ] **Section 4 `L181`:** add standing rule that each phase updates `AGENTS.md`/`README.md` lines it invalidates in the same commit, with 6b doing final sync (M16).
   - [ ] **Phase 0 (`L200–225`):**
     - Move formatting-baseline bullet (`L208`) above CI checks bullet (`L207`).
     - Specify CI job image with C build tools + `wasm32-unknown-unknown` + Dioxus CLI `0.7.10`, `postgres:17-alpine` service `alias: postgres` with matching `POSTGRES_USER`/`POSTGRES_PASSWORD`/`POSTGRES_DB` env and readiness wait.
     - Add Phase 0 `TEST_DATABASE_URL`-gated `SELECT 1` DB smoke test so the CI non-skip guard passes immediately while local pure `cargo test` skips when unset.
     - Update `AGENTS.md:66` in Phase 0 alongside `L35–36` (H6, B1, M16).

3. **Phase 1 (`L233–259`):**
   - [ ] Add `tests/` and `AGENTS.md` (and `README.md` if documenting eager config) to `Files touched`.
   - [ ] Specify explicit `db::init()` populating `DB` OnceCell, `db::get()` non-lazy `Result`, safe non-`?` fallback for `Option`/`()` callers, and `std::process::exit(1)` error path (never returning `Err` into `dioxus::serve` `.unwrap()`).
   - [ ] Specify subprocess startup tests run from clean temp cwd without `.env` and DB-down uses unreachable loopback URL override; manual unknown-email Helloasso smoke is manual-only.
   - [ ] Replace `` `ServiceUnavailable` `` with "user-safe HTTP 503 `ServerFnError` (→ `AppError::ServiceUnavailable` in 2a)".
   - [ ] Add `cargo fmt --all -- --check` and `dx check --web` to `Verification` (H2, H1, M16).

4. **Phase 2 (`L267–316`) — split into 2a/2b/2c/2d or equivalent focused sessions:**
   - [ ] Split checklist per M17 (`2a` session/D7/input bounds; `2b` `AppError` migration; `2c` D4; `2d` D5) and update `L314`/`L316` sub-phase labels and review-gate placement.
   - [ ] Add `src/api/mod.rs`, `README.md`, `AGENTS.md` to `Files touched` (M9, M2, M16).
   - [ ] In `AppError` migration bullet (`L281`): keep `db_err -> ServerFnError` until Phase 4; sanitize via `src/server/error.rs` conversions at migrated API boundaries (B5).
   - [ ] D7 max length lives in `verify_password_validity` (`L285` no forward D4 reference); Origin/Host pure helper check runs first in middleware; `PUBLIC_ORIGIN` semantics per D7 edit (M17, M11, M15).
   - [ ] D4 (`2c`): specify unconditional per-startup `ALTER TABLE` outside `already_initialized` early return; `LoginOutcome` shared enum; session-independent atomic `FOR UPDATE` rotation endpoint; `log_activity` for `password_changed`/`login` and `audit_logs` for `reset_password`; self-reset modal → `/login`; `Uuid::new_v4().simple()` CSPRNG string (B4, M1, M11).
   - [ ] Self-service password change revokes other sessions keeping current session (`L280`) to stay compatible with 5a state refresh (M12).
   - [ ] Document residual D4/D7 risks in `README.md` and add `AGENTS.md` updates (`:48`–`:49`); add `TEST_DATABASE_URL` test command, `cargo fmt --all -- --check`, `dx check --web`, and `docker compose -f compose-infra.yaml config` to `Verification` (M2, M16, B1, H1).

5. **Phase 3 (`L324–381`):**
   - [ ] Add `src/api/mod.rs`, `src/server/config.rs`, `.env.example`, `Cargo.toml`, `Cargo.lock`, `AGENTS.md`, `README.md` to `Files touched` (and `migrations/0003_*.sql` only if `pg_trgm` adopted, otherwise drop conditional `pg_trgm`/`unless benchmarked` text and `src/api/db.rs` if not keeping `db.rs` re-exports) (M8, M5, M6, M16).
   - [ ] Runner (`L340`): pin one connection for session advisory lock + migrations; insert `schema_migrations` row **inside the same transaction before commit**; SHA-256 checksums via `sha2`; search-path-relative `to_regclass('users')` and explicit connection parameter for test isolation (B3, M8).
   - [ ] Baseline-mark (`L341`): unconditional idempotent `must_change_password` `ALTER` inside baseline-mark transaction before verification; reference `migrations/0001_baseline.sql` not `src/init.sql` (B4, M5).
   - [ ] Explicit commit order: `0002` data normalization commit before app `email = normalized` lookup switch commit (H3).
   - [ ] Fix `L355` `update_game` `verify_game` wording preserving `won_score > lost_score` domain check; index `users(member_since DESC, username ASC)`; stale `src/init.sql:101` ref and un-presented-session cleanup clarification (M4, M5).
   - [ ] Fix `Done when` `L381` log vs wire raw-SQL wording (`sqlx_logging` decision explicit); remove duplicate D4 lifecycle test duplication with Phase 2 (`L379` keep only concurrency stress); ensure `cargo fmt --all -- --check` and `dx check --web` in `Verification` (M7, B1, H1).

6. **Phase 4 (`L389–416`):**
   - [ ] Add `src/api/mod.rs` to `Files touched`; lock `Page<T> { items, page, total }` (remove `if Page<T>`/`or has_more`); replace duplicate `fix list_games total` with exposing 3b total + adding leaderboard/history counts (M9, M3).
   - [ ] Add `cargo fmt --all -- --check` and `TEST_DATABASE_URL=... cargo test ...` to `Verification`; clarify `types.rs` `cfg_attr(feature = "server")` SeaORM allowance and drop vague `L402` P3 (H1, L2, L3).

7. **Phase 5 (`L424–485`) — swap hub and split order:**
   - [ ] Swap 5c and 5d so router-hub IA (`5c`) precedes moderation directory split (`5d`) (update internal heading numbers; all `src/client/moderation.rs` line refs in hub sub-phase then point to an existing file). Update 5b `L450` forward wording (H4).
   - [ ] Add `src/client/mod.rs`, `src/client/components/mod.rs`, `public/fonts/` (self-hosted font files) to `Files touched`; specify manifest `href="/manifest.json"` if file is `public/manifest.json` (M9).
   - [ ] Specify `GameCard` optional header props/slots (`recorded_by`, own Elo badge) avoiding `GameSearchItem` DTO change (M13); correct 5d/hub back-link targets per M14 (`:302` → `ModerationUsers` with "← Retour aux utilisateurs"; Navbar stays hub).
   - [ ] `PageSwitcher` `total`/`page_size` props noted in pagination bullet; add Next-disable and self-hosted fonts checks to `Done when` (`L485`); add `cargo fmt --all -- --check` to `Verification` and `dx build --web --release` to `5b` sub-phase gate (M3, M9, H1).

8. **Phase 6 (`L493–535`):**
   - [ ] `Files touched`: add `index.html`, `public/landing.html` (plus external theme script if created), drop `rust-toolchain.toml`, clean `.env.example (if not added in Phase 1)` note (M10, M16).
   - [ ] 6a: specify `'wasm-unsafe-eval'` in CSP `script-src` and headers `.layer(...)` applied after all routes; healthcheck client present in runtime image (add `curl` to runtime apt packages or TCP probe); concrete D9 deploy script/job + regex SHA guard (M10, H5).
   - [ ] 6b: fix doc line refs (`AGENTS.md:48–49` unwrap+sync removal, `README.md:27–33` init.sql/lazy removal), drop `TZ` from env-required list, drop optional `ELO_SYSTEM.md` edit and `if desired` cache-mount checklist bullet (M16).
   - [ ] `Verification`: add `cargo fmt --all -- --check`, `dx check --web`, `docker compose -f compose-infra.yaml config` (and `-f` negative checks with `IMAGE_TAG` unset/empty vs deploy-script `latest` check), and one unconditional chosen audit command (no `# if adopted:`) (H1, H5).
