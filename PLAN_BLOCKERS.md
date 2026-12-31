# PLAN_BLOCKERS — Remaining Open Issues, Resolutions & Incremental Steps

> **Scope of this file:** This document now tracks **only what is still open** from the previous 31-finding audit (`B1–B5`, `H1–H6`, `M1–M17`, `L1–L3`) **plus the small regressions/gaps introduced by the edit pass** that tried to close them.
> **Target file to fix:** `MODERNIZATION_PLAN.md` (the roadmap document). Do **not** modify Rust, SQL, Docker, Compose, or CI source files while fixing these items.
> **Line numbers:** Line numbers below refer to `MODERNIZATION_PLAN.md` at **577 lines** as audited. After earlier edits shift line numbers, locate text by the quoted snippets, never by line number alone.

---

## 1. Audit Result Summary

Of the original **31 IDs**: **21 are fully resolved**, **9 are partially resolved**, **1 is unresolved (`B3`)**. One new Low documentation cross-reference issue (`O13`) was introduced by the `6a` `/theme-init.js` change.

### 1.1 Frozen Baseline of the Original 31 IDs (snapshot — do not edit during fix steps)

This table records the audit baseline. Live progress is tracked only by the `**Status:**` lines in Section 3 (`O1`–`O13`).

| Original ID | Baseline status | Open item(s) covering what remains |
|---|---|---|
| **B1** | Partial | `O3`, `O4`, `O5`, `O6` |
| **B2** | Resolved | — |
| **B3** | **Unresolved (Blocker)** | `O1` |
| **B4** | Resolved | — |
| **B5** | Partial | `O8` |
| **H1** | Partial | `O9` |
| **H2** | Resolved | — |
| **H3** | Partial | `O2` |
| **H4** | Partial | `O11` |
| **H5** | Partial | `O10` |
| **H6** | Resolved | — |
| **M1** | Resolved | — |
| **M2** | Resolved | — |
| **M3** | Resolved | — |
| **M4** | Resolved | — |
| **M5** | Partial (Low residue) | `O12` |
| **M6** | Resolved | — |
| **M7** | Resolved | — |
| **M8** | Partial | `O3`, `O4`, `O6` |
| **M9** | Resolved | — |
| **M10** | Resolved (introduced `O13` doc target gap) | `O13` (new Low item) |
| **M11** | Partial (edit introduced forward dependency) | `O7` |
| **M12** | Resolved | — |
| **M13** | Resolved | — |
| **M14** | Resolved | — |
| **M15** | Resolved | — |
| **M16** | Resolved | — |
| **M17** | Resolved | — |
| **L1** | Resolved | — |
| **L2** | Resolved | — |
| **L3** | Resolved | — |

### 1.2 Open Items Index (live status is in each item's `**Status:**` line)

| Open ID | Severity | Original ID link | Step | Short title |
|---|---|---|---|---|
| **O1** | Blocker | `B3` | Step 1 | Migration row inserted after commit; session lock not on a pinned connection |
| **O2** | High | `H3` | Step 1 | 3a Commit A lowercases stored emails while old raw-input lookup still runs |
| **O3** | High | `B1` / `M8` | Step 2 | `test_support.rs` created in Phase 3 but needed for Phase 0–2 DB tests |
| **O4** | High | `B1` / `M8` | Step 2 | Per-test isolated DB/schema promise incompatible with global `DB` `OnceCell` |
| **O5** | High | `B1` | Step 2 | Phase 1 `tests/` startup-success / bootstrap-failure cases not `TEST_DATABASE_URL`-gated |
| **O6** | Medium | `B1` / `M8` | Step 2 | Local `leaderboule_test` base DB not created by setup; D8 test-list parenthetical stale |
| **O7** | High | `M11` regression | Step 3 | D6 `aggregate_payers` casing tests placed in D7 and Phase 2 before D6 lands |
| **O8** | Medium | `B5` residual | Step 3 | 2b still lists `db.rs:118-120` (`db_err`) under replacing strings with `AppError` |
| **O9** | High | `H1` regression | Step 4 | Negative `! docker compose ... config` checks run without unsetting required env vars |
| **O10** | Medium | `H5` | Step 4 | Deploy script / `compose-infra.yaml` never synced from pipeline to host directory |
| **O11** | Medium | `H4` residual | Step 5 | 5d `L503–504` reference `src/client/moderation.rs` after `L501` splits that file |
| **O12** | Low | `M5` residual | Step 5 | 3a `L372` still cites `src/init.sql:81` after `src/init.sql` is removed |
| **O13** | Low | New from `M10` | Step 5 | 6b doc sync omits `AGENTS.md:56` after moving inline theme scripts to `/theme-init.js` |

---

## 2. Rules for Every Fix Session

1. Edit **only** `MODERNIZATION_PLAN.md` (content fixes) and `PLAN_BLOCKERS.md` (the `**Status:** OPEN` → `**Status:** RESOLVED` line + one short evidence sentence of the specific `O#` items you resolved). Never delete unfixed items or weaken a locked decision (`D1–D9`) or Non-Goal.
2. Run only read-only verification commands (`grep`, `sed`, `cat`, `git diff`, `git status`). Do **not** run `cargo build`/`cargo check`/`cargo test` (not needed for Markdown edits), database commands, Docker containers, or `git commit`.
3. Do not add new features, new abstractions, framework changes, or optional A/B alternatives. Apply the minimal exact fix specified below (or an equivalent strictly tighter edit).
4. Keep line references accurate and cross-references consistent with the sub-phase labels currently in `MODERNIZATION_PLAN.md` (`2a`–`2d`, `3a`–`3c`, `5a`–`5e`, `6a`–`6b`).
5. Only mark an `O#` resolved when every bullet in its **Closure check** passes. Leave `**Status:** OPEN` untouched on anything incomplete and report it.

---

## 3. Detailed Remaining Issues (O1–O13)

### O1 — 3a migration row still inserted after commit; `&DatabaseConnection` is a pool, not a pinned session
- **Original ID:** `B3` (Blocker, unresolved)
- **Severity:** Blocker
- **Step:** Step 1
- **Status:** RESOLVED — 3a Runner now inserts each migration's schema_migrations row in the same transaction before COMMIT and uses a dedicated max_connections(1) single physical session for lock, transactions, and unlock.
- **Exact locations:** `MODERNIZATION_PLAN.md` 3a `L365–366` (Runner bullet); cross-check D1 `L42–45`.
- **Current problematic text (quoted from `L366`):**
  - `"migration runner takes an explicit &DatabaseConnection (or &impl ConnectionTrait where transactions allow, i.e. a pinned &DatabaseConnection session)"` (with backticks around types)
  - `"apply each pending migration in its own transaction and insert its row only after commit"`
- **Why this is still broken:**
  1. Committing migration DDL and inserting its `schema_migrations` row *after* commit leaves a crash window. If the process/host crashes between the two operations, `0001`/`0002` DDL is committed in Postgres while `schema_migrations` has no row. Next startup replays `0002`'s non-idempotent `CREATE UNIQUE INDEX users_email_lower_unique_idx` (and `0001` DDL on fresh DBs), hits SQL error, and D2 eager fail-fast startup exits non-zero → restart loop on production.
  2. SeaORM 2's `DatabaseConnection` is a **connection pool** wrapper for SQLx (`sea-orm-2.0.4/src/database/db_connection.rs:27–33`), not a pinned single session. A session-level PostgreSQL advisory lock (`pg_advisory_lock`) belongs to one physical TCP connection. If lock acquisition runs via pooled `&DatabaseConnection` and `db.begin()` checks out another pooled connection, the migration runs *without* holding the advisory lock (and unlock can hit yet another connection or leak a lock back into the pool).
- **Minimal exact fix:**
  - In 3a `L366`, delete `and insert its row only after commit`. Replace with atomic wording: each pending migration's DDL **and its `schema_migrations` row insert run inside the same transaction before `COMMIT`**. (Also confirm `schema_migrations` table creation + `0001` baseline-mark insert happen in one transaction on that same session.)
  - Replace the false "`&DatabaseConnection` (i.e. a pinned session)" parenthetical with a real single-session mechanism: e.g. the migration runner opens a **dedicated migration `DatabaseConnection` with `ConnectOptions::max_connections(1)`** (same `DATABASE_URL`/pool timeouts, dropped at end of migration run so its single physical session closes on error and releases any session lock), or acquires one dedicated physical connection handle and runs every query/transaction/unlock on it. Explicitly state: lock acquire, every migration transaction, `schema_migrations` inserts, and `pg_advisory_unlock` (on clean completion) all execute on that **same single physical session**.
- **Closure check:**
  - `grep -n "insert its row only after commit" MODERNIZATION_PLAN.md` returns **0 matches**.
  - 3a `L366` explicitly puts `schema_migrations` insert inside the same transaction before commit, and specifies a single physical session (e.g. dedicated `max_connections(1)` pool or explicit acquired connection) for lock + transactions + unlock, never calling pooled `&DatabaseConnection` a "pinned session".

### O2 — 3a Commit A lowercases stored emails before app lookup normalization lands
- **Original ID:** `H3` (High, partial)
- **Severity:** High
- **Step:** Step 1
- **Status:** RESOLVED — 3a gate now requires 0002 normalization and the email = normalized lookup switch in one deployable commit/squash-merged MR with no independently deployable intermediate commit.
- **Exact locations:** `MODERNIZATION_PLAN.md` 3a gate `L363` (Commit order D6); cross-check D6 `L127–129` (`email = normalized` lookup).
- **Current problematic text (quoted from `L363`):**
  `"Commit A lands the D1 migration runner + 0002 data/index migration (old exact lookup still finds existing rows for existing casing; migrations complete before serving). Commit B lands normalize_email and switches boundary/lookup queries to email = normalized."` (backticks omitted here only for readability; match the bullet starting `> **Commit order (D6):**`)
- **Why this is still broken:**
  - After Commit A (`0002` runs `UPDATE users SET email = lower(btrim(email))`), a user previously stored as `Mixed@Case.com` has row `mixed@case.com`. The old app still queries `email = raw_input`. A user typing `Mixed@Case.com` (their exact previous login casing) now **misses** until Commit B lands. The parenthetical only holds for already-lowercase input, not for "existing casing" in general.
  - CI builds and pushes `$CI_REGISTRY_IMAGE:$CI_COMMIT_SHORT_SHA` per default-branch commit (`.gitlab-ci.yml:25`), and D9's later deploy model advances production per published SHA. So an intermediate Commit A image SHA is independently pullable/deployable. Sequencing commits A then B in git does **not** guarantee production never runs SHA A without SHA B.
- **Minimal exact fix:**
  - Replace the `> **Commit order (D6):**` block at `L363` with an **atomic single-deploy-unit rule**: D6's `0002` data/index migration and the app-side `normalize_email` + `email = normalized` lookup switch must land in **one deployable commit / squash-merged MR**, so no intermediate commit on default branch has normalized DB rows without normalized lookup input (or vice versa). Explicitly delete the false parenthetical `"old exact lookup still finds existing rows for existing casing"`. (Acceptable equivalent: transitional lookup `lower(email) = normalize_email(input)` before `0002` switch, which is safe in both states — prefer the single atomic commit wording as simplest.)
- **Closure check:**
  - `grep -n "old exact lookup still finds existing rows for existing casing" MODERNIZATION_PLAN.md` returns 0 matches.
  - 3a states unambiguously that `0002` normalization and the `email = normalized` lookup switch reach production atomically together (no independently deployable intermediate commit).

### O3 — `src/server/test_support.rs` is created in Phase 3 but required by Phase 0–2 DB tests
- **Original ID:** `B1` / `M8` (High, partial)
- **Severity:** High
- **Step:** Step 2
- **Status:** RESOLVED — Phase 0 now creates `test_support.rs` and `mod test_support;`, and D8, Phase 3 Files touched and 3a describe extending it with D1 provisioning while pre-3a tests use its SQL path.
- **Exact locations:**
  - D8 `L146` (`via src/server/test_support.rs`)
  - D8 `L148` (Phase 0 smoke test) and `L148` rollout (`Phase 1 bootstrap failure, Phase 2 D4/D5` DB tests)
  - Phase 0 `Files touched` `L200` and checklist `L209` (smoke test, no `test_support.rs` listed)
  - Phase 1 `Verification` `L258–260` and Phase 2 `Verification` `L328–330` (run DB-backed tests before Phase 3)
  - Phase 3 `Files touched` `L354` (`src/server/test_support.rs (new, cfg(test)...)`), `src/server/mod.rs` `L352`, and `3a` `L375` (harness creation placed in 3a).
- **Why this is broken:**
  - The plan routes DB tests through the shared `test_support` helper (`TEST_DATABASE_URL` skip/gate logic and isolated DB/schema setup), yet that file and its `mod.rs` declaration only appear in Phase 3. Phase 0's smoke test and Phase 1's and Phase 2's DB tests run and must pass CI **before** Phase 3 exists — forward dependency on a helper module created two phases later.
- **Minimal exact fix:**
  - Move creation of `src/server/test_support.rs` (`#[cfg(test)]` only) and `#[cfg(test)] mod test_support;` in `src/server/mod.rs` to **Phase 0** (where the first DB test — the `SELECT 1` smoke test — is introduced). Add both files to Phase 0 `Files touched` (`L200` area; note `src/server/mod.rs` is not currently listed there).
  - In Phase 0 `L209` state that `test_support.rs` provides the shared `TEST_DATABASE_URL` gate helper (skip cleanly locally when unset; fail rather than silently skip in the required CI DB job).
  - Update D8 `L146`, Phase 3 `Files touched` `L354`, and 3a `L375` to say `test_support.rs` is **created in Phase 0** and **extended in 3a** with D1-migration-runner database/schema provisioning (pre-3a tests use its pre-3a isolated DB/schema SQL provisioning — never claim it is "new" in Phase 3).
  - Also in D8 `L146` update the parenthetical `(D1, D4, D6 and later DB work)` to `(Phase 1–2 bootstrap/D4/D5 DB tests, D1, D6, and later DB work)` (or include `D5` explicitly) so it matches `L148`.
- **Closure check:**
  - Phase 0 `Files touched` contains `src/server/test_support.rs` and `src/server/mod.rs`.
  - Phase 3 `Files touched` and `3a` `L375` no longer call `test_support.rs` "(new)" — they describe extending the Phase 0 helper with D1 migration provisioning.
  - No text implies Phase 1 or Phase 2 DB tests use `test_support.rs` before Phase 0 creates it.

### O4 — Per-test/per-module isolated DB/schema harness cannot work through global `DB` `OnceCell`
- **Original ID:** `B1` / `M8` (High, partial)
- **Severity:** High
- **Step:** Step 2
- **Status:** RESOLVED — D8, 3a, 3b/3c and Non-Goals now require explicit-connection implementations with thin global `db::get()` wrappers and state DB tests never depend on the global `DB` `OnceCell`.
- **Exact locations:**
  - D8 `L147` (`create an isolated ephemeral database per test or test module (or schemas with a per-test search_path set on every connection in the test pool)`), `L148` (`pre-3a DB tests use isolated databases/schemas`)
  - Phase 1 `L242` (`DB` `OnceCell` set once by `db::init()`, `db::get()` non-lazy global lookup)
  - 3a `L375` (test pool `search_path` wording), `3b` `L379–384`, `3c` `L390` (`&impl ConnectionTrait` general statement and `pub use` re-exports keeping `src/api/db.rs` callers unchanged)
  - Non-Goals `L169` (`plain functions and &impl ConnectionTrait where useful`). Repo fact: `src/server/db.rs` and `src/server/moderation.rs` functions call global `db::get().await` internally.
- **Why this is broken:**
  - Tests live inside `src/` as `#[cfg(test)]` unit tests and run in **one test-binary process**. Rust's `tokio::test`/test harness runs tests in that process concurrently by default, and a `tokio::sync::OnceCell<DatabaseConnection>` (`DB`) can be set **only once** per process.
  - Existing query/mutation functions (`register_game`, `update_stats`, moderation functions, D4 credential/reset helpers) call global `db::get()` internally rather than receiving a connection parameter. If every test/module provisions its own DB or sets a different `search_path` on its own test pool, those functions ignore the test pool and all hit whichever single database/pool `DB` was initialized with — or tests fight over `OnceCell` initialization.
- **Minimal exact fix:**
  - Add one universal rule to D8 `L147`/`L148` and reference it in 3a `L375` (and 3b/3c `L379–390` so signatures stay coherent):
    "Any production DB function exercised by DB integration tests is structured as an **explicit-connection implementation** (`conn: &impl ConnectionTrait` for non-transactional queries/mutations, `&DatabaseConnection` for transaction entry points that call `.begin()`), with the existing public `db::get()`-using function kept as a thin wrapper passing global `db::get()` to it. DB tests always call the explicit-connection entry points with their own per-test/module pool and never mutate or depend on the global `DB` `OnceCell`. Public wrapper signatures remain unchanged, so `src/api/db.rs` and other callers need no Phase 1–3 signature churn."
  - Explicitly confirm pre-3a Phase 1/2 DB tests follow the same rule (extract explicit-connection inner helpers for D4 reset/rotation/D5 non-persistence functions they test; for the subprocess `tests/` startup tests see `O5` — those spawn a separate OS process per test with its own `DATABASE_URL` and therefore never share the parent process's `DB` OnceCell).
- **Closure check:**
  - D8 and 3a `L375` state tests pass explicit connections/pools to production code paths rather than swapping global `DB` `OnceCell` per test/module.
  - Text preserves thin global `db::get()` wrappers so `src/api/db.rs` callers stay source-compatible (or explicitly lists `src/api/db.rs` in Phase 3 `Files touched` if choosing caller edits instead — prefer wrappers).

### O5 — Phase 1 `tests/` DB-dependent subprocess tests not gated on `TEST_DATABASE_URL`
- **Original ID:** `B1` (High residual)
- **Severity:** High
- **Step:** Step 2
- **Status:** RESOLVED — D2 and Phase 1 now gate startup-success/bootstrap-failure subprocess tests on `TEST_DATABASE_URL` (skip when unset, run in CI DB job) and mark plain `cargo test` service-free.
- **Exact locations:**
  - D2 `L65` (startup success and non-zero exit via `tests/` subprocess tests)
  - Phase 1 `L246` (subprocess tests in `tests/` covering startup success, missing `DATABASE_URL`, unreachable DB, and **bootstrap failure**)
  - Phase 1 `Verification` `L256` (`cargo test --no-default-features --features server` without `TEST_DATABASE_URL`) and `L258–260` (`TEST_DATABASE_URL=... cargo test`)
  - D8 `L146` (pure tests run everywhere with no services; DB tests skipped locally when `TEST_DATABASE_URL` unset; `tests/` limited to spawning `CARGO_BIN_EXE_leaderboule`).
- **Why this is broken:**
  - **Startup success** and **bootstrap failure** subprocess tests both require a real PostgreSQL server and a controlled database state. (Bootstrap failure needs a reachable Postgres with deliberately conflicting DDL state, e.g. pre-existing `games` table without `users`, so `init.sql` fails.)
  - Neither D2 `L65` nor Phase 1 `L246` says these two cases are `TEST_DATABASE_URL`-gated and skipped when unset. Un-gated, they execute during the service-free `cargo test` run at `L256` and fail locally without a database — violating D8's pure-test rule.
  - Because `tests/` cannot import crate-internal helpers from the binary-only crate, the plan should clarify how `tests/` creates conflicting schema and connects to the base DB: integration tests can use direct **external crate dependencies already in `[target.'cfg(not(target_arch = "wasm32"))'.dependencies]`** (such as `sea_orm` itself) or plain `tokio::process`/`std::process` + SQL client connections — they just cannot `use leaderboule::...`.
- **Minimal exact fix:**
  - In D2 `L65` and Phase 1 `L246`, explicitly classify the subprocess tests:
    - Pure/subprocess-no-DB cases (missing `DATABASE_URL` from clean temp cwd without `.env`; unreachable DB via unused loopback port override) run **unconditionally** in plain `cargo test`.
    - DB-dependent subprocess cases (startup success; bootstrap failure induced by conflicting schema on a throwaway DB) are **`TEST_DATABASE_URL`-gated and skip cleanly locally when unset** (using the same required-in-CI non-skip semantics via a small self-contained env check inside `tests/`, since `tests/` cannot import `#[cfg(test)] mod test_support`). In `tests/`, seed the conflicting schema using direct `sea_orm` SQL on an explicit test connection derived from `TEST_DATABASE_URL` (never targeting a shared/dev/prod DB), then spawn the child binary with `DATABASE_URL` pointed at that throwaway DB and isolated `PORT`.
  - Keep `tests/` limited to spawning `env!("CARGO_BIN_EXE_leaderboule")` (plus direct external-crate test setup/teardown SQL in the test parent process) so D8 `L146` stays true.
- **Closure check:**
  - D2 `L65` and Phase 1 `L246` explicitly state startup-success and bootstrap-failure subprocess cases skip when `TEST_DATABASE_URL` is unset and run when set (CI DB job).
  - Plain `cargo test --no-default-features --features server` at `L256` is explicitly service-free.

### O6 — Local `TEST_DATABASE_URL` base database `leaderboule_test` is never created; stale D8 test parenthetical
- **Original ID:** `B1` / `M8` (Medium, test setup gap)
- **Severity:** Medium
- **Step:** Step 2
- **Status:** RESOLVED — Phase 1–4 local DB test blocks now include the one-time `createdb -U leaderboule leaderboule_test` setup and state tests never run against the dev `leaderboule` database.
- **Exact locations:** Local DB test commands in Phase 1 `L259`, Phase 2 `L329`, Phase 3 `L405`, Phase 4 `L442` (`postgres://leaderboule:leaderboule@127.0.0.1:5432/leaderboule_test`); D8 `L147` (`TEST_DATABASE_URL` points to an existing admin/base database); `docker-compose.yml:8–10` (creates only `POSTGRES_DB`, default `leaderboule`).
- **Why this is broken:**
  - The harness connects to `TEST_DATABASE_URL` as an **existing** admin/base database and then runs `CREATE DATABASE` for per-test databases. PostgreSQL refuses a connection if database `leaderboule_test` does not exist yet (`FATAL: database "leaderboule_test" does not exist`). Fresh `docker compose up -d postgres` only creates `leaderboule`.
  - Pointing at the dev `leaderboule` DB instead is explicitly forbidden by D8 (`L147` never target a dev database) and by the plan's throwaway-test-DB comments — so the right base DB is a dedicated `leaderboule_test` database that must be created once first.
- **Minimal exact fix:**
  - Add a short one-time setup instruction directly above the local DB test command in Phase 1 (and referenced by Phase 2, Phase 3, Phase 4 local blocks — put full command in Phase 1 `L258` comment and short reference comment in Phases 2/3/4):
    `# One-time local setup if missing: docker compose exec postgres createdb -U leaderboule leaderboule_test`
    (or state an equivalent `psql`/`CREATE DATABASE` command using `${POSTGRES_USER}`). Note `TEST_DATABASE_URL` is only the harness's **base connection**; tests create isolated ephemeral databases from it and never run tests/migrations against the dev `leaderboule` DB itself.
- **Closure check:**
  - Every local `TEST_DATABASE_URL` block is backed by an explicit pre-creation instruction for `leaderboule_test` (or equivalent), and text states tests never run against dev `leaderboule`.

### O7 — D6 `aggregate_payers` case-insensitivity tests demanded in D7 and Phase 2 before D6 exists
- **Original ID:** `M11` (edit introduced forward dependency)
- **Severity:** High
- **Step:** Step 3
- **Status:** RESOLVED — Removed the D6 `aggregate_payers` casing test clauses from D7 and Phase 2 verification; grep now matches only D6 and Phase 3.
- **Exact locations:**
  - D7 `L140`: contains `add pure unit tests on aggregate_payers/HelloassoResponse for D6 casing with zero network/Helloasso calls;` (with backticks)
  - Phase 2 `Verification` `L336`: contains `and Helloasso casing has pure unit tests on aggregate_payers/HelloassoResponse with zero network calls;`
  - Already covered in the right places: D6 `L130` and Phase 3 `L408` (`Helloasso comparison casing via pure unit tests on aggregate_payers/HelloassoResponse ...`).
  - Phase 3a `L373` implements `normalize_email` comparison in `aggregate_payers`; `src/server/helloasso.rs:226` is case-sensitive today (`payer_email == email`); 2d `L311` explicitly defers normalization helper to 3a.
- **Why this is broken:**
  - Testing D6 case-insensitive payer matching in Phase 2 asserts behavior that is only implemented in Phase 3a. Phase 2's own test gate (`L336`) therefore fails against Phase 2 code. It also misplaces a D6 email-normalization test inside D7 (rate-limiting/CSRF decision).
- **Minimal exact fix:**
  - Delete the clause `add pure unit tests on \`aggregate_payers\`/\`HelloassoResponse\` for D6 casing with zero network/Helloasso calls;` from D7 `L140` (keep everything else in `L140`).
  - Delete `and Helloasso casing has pure unit tests on \`aggregate_payers\`/\`HelloassoResponse\` with zero network calls` from Phase 2 `L336` (fix surrounding punctuation cleanly, e.g. `... before \`create_hash\`; oversized page/search rejected`).
  - Do not touch D6 `L130` or Phase 3 `L408` — they already keep pure zero-network `aggregate_payers` tests in Phase 3.
- **Closure check:**
  - `grep -n "aggregate_payers" MODERNIZATION_PLAN.md` matches **only** D6 (L128, L130) and Phase 3 (L373, L408) lines — never D7 `L140` or Phase 2 `L336`.

### O8 — 2b `AppError` bullet still contradicts itself on `db_err` / `db.rs:118-120`
- **Original ID:** `B5` (Medium residual)
- **Severity:** Medium
- **Step:** Step 3
- **Status:** RESOLVED — 2b now converts/sanitizes those errors at the API boundaries while `db_err` and unmigrated helpers keep returning `ServerFnError` until Phase 4.
- **Exact location:** Phase 2 `2b` `L299`.
- **Current contradictory text inside `L299`:**
  - Earlier sentence: `"keep db::db_err returning ServerFnError in 2b ... Change db_err and remaining db.rs/api/db.rs signatures in Phase 4"` (backticks around identifiers in file).
  - Later sentence in the **same bullet**: `"Replace raw DbErr/Argon2/reqwest strings (src/server/db.rs:118-120, src/server/auth.rs:568-569,635-638, src/server/helloasso.rs:85-88) with sanitized AppError variants and log only source details server-side."` (`src/server/db.rs:118-120` IS `db_err` itself; the cited `auth.rs`/`helloasso.rs` sites also sit inside `ServerFnError`-returning helpers in 2b).
- **Why this is still broken:**
  - Editing `src/server/db.rs:118-120` (`db_err`) to produce `AppError` in 2b breaks ~60 `.map_err(db_err)` call sites in `db.rs`/`access.rs`/`audit.rs`/`auth.rs`/`moderation.rs` that still return `Result<_, ServerFnError>` and `src/api/db.rs` wrappers that remain `ServerFnError` until Phase 4. In-place replacing inner strings with `AppError` variants inside `Result<..., ServerFnError>` helper functions does not type-check without changing signatures or converting at boundaries.
- **Minimal exact fix:**
  - Rewrite that later sentence in `L299` so raw `DbErr`/Argon2/reqwest errors from those paths are **converted and sanitized at the `src/api/auth.rs` and `src/api/moderation.rs` boundaries in 2b** via `src/server/error.rs` (`From<DbErr>`/`From<reqwest::Error>` server conversions and `From<ServerFnError> for AppError` used at API call sites / `map_err`), while `db_err` and unmigrated `src/server/*` helper signatures keep returning `ServerFnError` until Phase 4.
  - Remove `src/server/db.rs:118-120` from any "replace with `AppError` variants" in-place list (or explicitly label it as converted at the boundary, edited in place only in Phase 4).
- **Closure check:**
  - No sentence in 2b instructs changing `db_err` or `db.rs` signatures to `AppError` in 2b; `db_err` signature change is mentioned only for Phase 4.

### O9 — Negative `! docker compose ... config` checks never unset env vars
- **Original ID:** `H1` (Verification regression introduced during fix)
- **Severity:** High
- **Step:** Step 4
- **Status:** RESOLVED — Phase 2 and Phase 6 negative compose config checks now use `env -u POSTGRES_PASSWORD` and `env -u IMAGE_TAG`, with required `${POSTGRES_PASSWORD:?...}` syntax stated.
- **Exact locations:**
  - Phase 2 compose bullet `L294` (`PUBLIC_ORIGIN=https://${HOST}` — plain `${HOST}` without `:?`); Phase 1 compose bullet `L244` ("use required-variable syntax" for DB URL vars)
  - Phase 2 `Verification` `L333–336` (`L334`: `! docker compose -f compose-infra.yaml config` run right after positive `L333` in same shell environment; prose `L336` repeats claim)
  - Phase 6 `Verification` `L567–569` (`L568`: `! docker compose -f compose-infra.yaml config` right after positive `L567` with no unset override; `L569` `! IMAGE_TAG= ...` is fine because it overrides inline) and staging prose `L575` (`! docker compose -f compose-infra.yaml config` listed as failing when `IMAGE_TAG` unset).
- **Why this is broken:**
  - Running `! docker compose -f compose-infra.yaml config` with the exact same environment as the immediately preceding passing command makes compose **succeed**, so `!` flips exit code 0 to 1 and breaks the Verification script. To test "unset", the variable must be removed from the subprocess environment (`env -u VAR` or `(unset VAR; ...)`).
  - In Phase 2 `L334` the error comment says "when a required env var is unset/empty" without naming a variable that actually has `${VAR:?...}` guard (`PUBLIC_ORIGIN` at `L294` is `https://${HOST}` without `:?` on `HOST` or `PUBLIC_ORIGIN`).
- **Minimal exact fix:**
  - In Phase 6 `L568` and `L575` prose, write: `! env -u IMAGE_TAG docker compose -f compose-infra.yaml config` (with required vars otherwise present in environment). Keep `! IMAGE_TAG= docker compose -f compose-infra.yaml config` at `L569`.
  - In Phase 2, explicitly ensure at least one named variable checked by this test uses `${VAR:?...}` required syntax in `compose-infra.yaml` (e.g. `POSTGRES_PASSWORD`/`DATABASE_URL` DB credentials per Phase 1 `L244`, or `HOST` if making `HOST` required for `PUBLIC_ORIGIN`), and replace `L334` with `! env -u POSTGRES_PASSWORD docker compose -f compose-infra.yaml config` (matching whichever named required var you choose; update `L336` prose to name that exact command and variable, never a bare `! docker compose ... config`).
  - Check `Done when` `L338` / Phase 6 `L577` text doesn't claim bare `! docker compose` without env override if quoting commands (currently uses prose descriptions — fine to keep).
- **Closure check:**
  - Every negative `docker compose -f compose-infra.yaml config` command in `Verification` explicitly overrides/unsets the variable it tests (`env -u ...` or `VAR=`); no bare `! docker compose ... config` without env override remains.

### O10 — Host never receives updated `scripts/deploy-infra.sh` or `compose-infra.yaml`
- **Original ID:** `H5` (Medium partial)
- **Severity:** Medium
- **Step:** Step 4
- **Status:** RESOLVED — D9, 6a, Staging smoke and Done when now require the deploy job to sync `compose-infra.yaml` and `scripts/deploy-infra.sh` to the host and run the synced script for deploy/rollback.
- **Exact locations:** D9 `L158–160`; 6a `L548`; Phase 6 `Files touched` `L534` (`scripts/deploy-infra.sh` new); Phase 6 `Staging smoke` `L575` and `Done when` `L577`. Repo fact: `docker compose pull` only pulls container images; it never fetches shell scripts or compose YAML from the Git repo.
- **Why this is broken:**
  - D9/6a have the GitLab CI `deploy` job SSH to the school intranet host and run `IMAGE_TAG="$CI_COMMIT_SHORT_SHA" scripts/deploy-infra.sh` "in the host deployment directory", but never copy or update `scripts/deploy-infra.sh` or `compose-infra.yaml` on that host.
  - On first rollout the script is absent from the host directory unless placed manually out-of-band. On later deploys or rollback (`IMAGE_TAG=<previous_sha> scripts/deploy-infra.sh`), CI may execute an old script or an old `compose-infra.yaml` on the host (e.g. missing the `PUBLIC_ORIGIN` line or `IMAGE_TAG:?` syntax from later commits).
- **Minimal exact fix:**
  - In D9 `L158` and 6a `L548`, specify that before SSH execution (or as the CI job's transfer step) the `deploy` job copies the pipeline checkout's `compose-infra.yaml` and `scripts/deploy-infra.sh` to the host deployment directory (e.g. `scp` both files to the host dir, or update a git checkout on host to exact `$CI_COMMIT_SHORT_SHA` for those files). Invocation uses `./scripts/deploy-infra.sh` (or `bash scripts/deploy-infra.sh` so executable bit is not a failure point) with `IMAGE_TAG="$CI_COMMIT_SHORT_SHA"`.
  - Keep rollback consistent: rollback re-runs the script for the chosen `IMAGE_TAG=<previous_sha>` (running the current synced script/compose with the old immutable image SHA — additive forward-only schema makes this the intended model; state this explicitly if not already clear).
  - Update D9 `L158` first-rollout sentence and Phase 6 `Staging smoke`/`Done when` (`L575`/`L577`) to mention the file sync/host checkout step (and initial host `.env` setup once).
- **Closure check:**
  - Plan states how `compose-infra.yaml` and `scripts/deploy-infra.sh` get onto and stay updated on the host before execution, and rollback is described consistently with the synced script.

### O11 — 5d cites `src/client/moderation.rs` line ranges after `L501` splits that file
- **Original ID:** `H4` (Low–Medium residual of cross-reference check)
- **Severity:** Medium
- **Step:** Step 5
- **Status:** RESOLVED — 5d now states remaining `src/client/moderation.rs` citations are pre-split anchors into the `src/client/moderation/` submodules.
- **Exact locations:** Phase 5 `5d` `L501` (`split ... in src/client/moderation.rs into modules`) followed by `L503` and `L504` citing `src/client/moderation.rs:157-166`, `:291-297,1173-1177`, `:33`, `:203,1149`, etc. (`Files touched` `L458` also marks `src/client/moderation.rs → src/client/moderation/` replacement).
- **Why this is broken:**
  - Once 5d bullet 1 (`L501`) splits `src/client/moderation.rs` into `src/client/moderation/` submodules, that monolithic file path no longer exists for the async/pagination bullets in the same sub-phase. The cited numbers are pre-split line positions of a file that has also changed in 5b and 5c.
- **Minimal exact fix:**
  - In 5d `L503–504` (or in a short note directly under `L501`), clarify that all remaining `src/client/moderation.rs:...` citations in 5d are **pre-split source anchors mapped to the corresponding `src/client/moderation/` submodules** after the `L501` split, and edit bullet code paths to point to `src/client/moderation/` submodules (e.g. `` `src/client/moderation/` (async UX in the relevant list modules; pre-split refs `157-166`, `291-297`, `1173-1177`) `` or equivalent compact notation).
  - Minimal acceptable variant: keep existing numbers but add one explicit sentence in 5d before `L502` stating those `src/client/moderation.rs:...` numbers are pre-split anchor references into the new `src/client/moderation/` modules, not live file paths after `L501`.
- **Closure check:**
  - 5d unambiguously treats `src/client/moderation.rs` line numbers after `L501` as pre-split anchors into `src/client/moderation/` modules (or cites module paths directly).

### O12 — 3a `L372` still references `src/init.sql:81` inside Phase 3 after deletion
- **Original ID:** `M5` (Low residual)
- **Severity:** Low
- **Step:** Step 5
- **Status:** RESOLVED — 3a now cites `migrations/0001_baseline.sql` (`games_played_at_idx`) instead of removed `src/init.sql:81`.
- **Exact locations:** 3a `L372` (`... (\`src/init.sql:81\`, \`src/server/moderation.rs:713\`)`); Phase 3 `Files touched` `L353` (`src/init.sql` removed in 3a). Repo fact: `src/init.sql:81` is `games_played_at_idx ON games (played_at DESC)`.
- **Why this is a (small) issue:**
  - 3a deletes `src/init.sql` and moves baseline schema to `migrations/0001_baseline.sql` (`L353`). Inside 3a's own index checklist item, citing `src/init.sql:81` for baseline index order points to a deleted file instead of the baseline migration.
- **Minimal exact fix:**
  - In `L372` replace `` `src/init.sql:81` `` with `` `migrations/0001_baseline.sql` (`games_played_at_idx`) ``.
- **Closure check:**
  - Phase 3 checklist (3a/3b/3c bullets) contains zero remaining `src/init.sql` citations (historical Section 1 / D1 "Current" / migration move notes outside Phase 3 are fine and should stay).

### O13 — Moving theme scripts to `/theme-init.js` leaves `AGENTS.md:56` target out of 6b sync list
- **Original ID:** New Low regression from `M10` fix
- **Severity:** Low
- **Step:** Step 5
- **Status:** RESOLVED — 6b now explicitly updates `AGENTS.md:56` to reference shared `public/theme-init.js` (`/theme-init.js`) and theme-color sync with `src/client/theme.rs`.
- **Exact locations:**
  - Phase 6 `Files touched` `L538` (`public/theme-init.js (new shared pre-paint theme script)`)
  - 6a `L549` (moves both inline theme scripts to shared external `public/theme-init.js` served at `/theme-init.js`)
  - 6b `L554` (explicit doc-sync list — updates `AGENTS.md:48-49`, `AGENTS.md:12,36`, `AGENTS.md:42-45`, `AGENTS.md:66` — but **not** `AGENTS.md:56`)
  - `AGENTS.md:56` in repo: says `"inline scripts in index.html and public/landing.html set data-theme before first paint. Keep the theme-color hex values in src/client/theme.rs and both scripts in sync with --color-bg."`
- **Why this is an issue:**
  - After 6a, the two inline scripts no longer exist; a single shared `public/theme-init.js` does pre-paint theme work and holds the `theme-color` hexes. Standing rule `L180` generally requires updating `AGENTS.md` lines a phase invalidates, but `6b` `L554` is the explicit exhaustive documentation checklist item for final AGENTS sync and currently omits `AGENTS.md:56` — leaving agents told to sync "both scripts" in two HTML files that no longer have inline scripts.
- **Minimal exact fix:**
  - In 6b `L554`, add an explicit entry for `AGENTS.md:56`: update theming guidance to state pre-paint theme setup lives in shared `public/theme-init.js` (`/theme-init.js`, referenced by both `index.html` and `public/landing.html`), and keep `theme-color` hex values in `src/client/theme.rs` and `public/theme-init.js` in sync with `--color-bg` (plus `data-theme`/`localStorage` key `leaderboule-theme` consistency).
- **Closure check:**
  - 6b `L554` explicitly cites `AGENTS.md:56` and describes `public/theme-init.js` (not "both inline scripts").

---

## 4. Grouped Execution Steps (one prompt per step; run in fresh sessions for minimal context)

### Step 1 — Migration runner atomicity & D6 atomic cutover deploy safety
- **Open IDs:** `O1`, `O2`
- **Theme / why grouped:** Both fix migration/cutover safety inside the exact same 3a block (`L363–368`, plus a quick consistency glance at D1 `L42–45`). One session reads ~25 lines of plan instead of re-reading Phase 3 twice.
- **Do NOT touch in this step:** `test_support.rs`, `Verification` commands, Phase 2 bullets, Phase 5/6 references.

### Step 2 — D8 DB test harness architecture, explicit connection isolation & `TEST_DATABASE_URL` gating
- **Open IDs:** `O3`, `O4`, `O5`, `O6`
- **Theme / why grouped:** These four items are **mutually dependent parts of one DB test harness contract** (where `test_support.rs` is born, how production functions accept explicit test connections without breaking global `DB` wrappers, how `tests/` subprocess tests use external-crate setup and gate on `TEST_DATABASE_URL`, and how the local base DB exists before connecting). Splitting them across separate sessions invites two sessions designing conflicting harness interfaces or editing the same `L375`/`L146` bullets inconsistently. Reading D8 (`L145–150`), D2 `L65`, and Phase 0–4 DB test snippets once in one session is cheaper and safer.

### Step 3 — Phase 2 boundary error conversion & cross-phase test placement
- **Open IDs:** `O7`, `O8`
- **Theme / why grouped:** Both are localized Phase 2 scope/consistency corrections on `AppError` conversions and misplaced test requirements, touching only D7 `L140` and Phase 2 `L299`/`L336` (~5 long lines read). Tiny, fast context.

### Step 4 — Production compose required-var negative checks & D9 host script/compose delivery
- **Open IDs:** `O9`, `O10`
- **Theme / why grouped:** Both concern `compose-infra.yaml` required-variable semantics and how `scripts/deploy-infra.sh` is delivered and run on the production host — and **both touch the same long verification lines** (`L575` Staging smoke and `L577` Done when) plus D9 `L158` and 6a `L548`. Doing them in one session avoids two prompts overwriting each other's wording on the same lines.

### Step 5 — Stale path/line-anchor & AGENTS doc-target hygiene
- **Open IDs:** `O11`, `O12`, `O13`
- **Theme / why grouped:** Three pure, non-overlapping string/reference hygiene edits at widely separated, tiny target points (`L372`, `L501–504`, `L554`). Each needs only ~10 lines of context; batching them into one cheap session costs far fewer tokens than three separate sessions. In this same step, also run a read-only confirmation that all `O1`–`O13` statuses are `RESOLVED` and report whether all 31 original IDs are closed (set `STEP = FINAL` mode of the prompt for this check, or run `STEP = FINAL` right after Step 5).

### Recommended order
Run strictly in order **Step 1 → Step 2 → Step 3 → Step 4 → Step 5**, each in a **new LLM session** (so prior steps' context is not carried along). After Step 5, run one final `STEP = FINAL` audit prompt to confirm all 13 open items and all 31 original IDs are closed.
