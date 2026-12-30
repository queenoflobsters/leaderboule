
D1 = single-crate versioned migrations with production baseline-marking (LOCKED; production data preserved) ·
D2 = eager startup + fail-fast ·
D3 = internal `AppError` + safe messages, preserve wire shape initially ·
D4 = admin-issued temporary password now, email verification separately ·
D5 = env removal revokes env grant ·
D6 = lowercase + unique lower(email) ·
D7 = app-level limiter + Origin check, single-instance assumption ·
D8 = Postgres CI service + isolated fmt commit ·
D9 = immutable SHA deploy tag.
