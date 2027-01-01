# syntax=docker/dockerfile:1

# So I tried to use cargo chef but it's hella broken with dioxus. So it's Build Cache Mounts time 

# -------------------------
# --- STAGE 1 : builder ---
# -------------------------

# 1. Debian 13 (trixie) for building — image épinglée par digest
FROM rust:1-slim-trixie@sha256:80ef3a39857119e38e07dec5b547e64e0834a0454a94786fd3b4addf82d18f97 AS builder

# 2. Set the Dioxus version
ARG DIOXUS_CLI_VERSION=0.7.10

# 3. Install build dependencies and wasm target
# rustls est utilisé (pas OpenSSL), donc libssl-dev n'est pas nécessaire.
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config \
    curl \
    ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && rustup target add wasm32-unknown-unknown

# 4. Install cargo-binstall (version et empreinte SHA-256 épinglées,
#    binaire téléchargé puis vérifié au lieu du script distant `main`)
ARG CARGO_BINSTALL_VERSION=1.31.0
ARG CARGO_BINSTALL_SHA256=de50c507b1af1c336d4d2f509af572a432a635d5555168d9990648a537ad4e1a
RUN curl -L --proto '=https' --tlsv1.2 -sSf \
    "https://github.com/cargo-bins/cargo-binstall/releases/download/v${CARGO_BINSTALL_VERSION}/cargo-binstall-x86_64-unknown-linux-musl.tgz" \
    -o /tmp/cargo-binstall.tgz \
    && echo "${CARGO_BINSTALL_SHA256}  /tmp/cargo-binstall.tgz" | sha256sum -c - \
    && tar -xzf /tmp/cargo-binstall.tgz -C /usr/local/bin cargo-binstall \
    && rm /tmp/cargo-binstall.tgz

# 5. Install Dioxus CLI
RUN cargo binstall dioxus-cli@${DIOXUS_CLI_VERSION} -y --force

# 6. Change working directory
WORKDIR /app

# 7. Copy ONLY configuration and dependency manifests
COPY Cargo.toml Cargo.lock Dioxus.toml ./

# 8. Create a dummy Dioxus fullstack app
RUN mkdir -p src && \
    cat << 'EOF' > src/main.rs
use dioxus::prelude::*;
fn main() {
    #[cfg(feature = "server")]
    dioxus::serve(|| async move { Ok(dioxus::server::router(app)) });
    #[cfg(not(feature = "server"))]
    dioxus::launch(app);
}
fn app() -> Element { rsx! { div { "dummy" } } }
EOF

# 9. Build dependencies with a throwaway app
RUN dx bundle --web --release

# 10. Remove every artifact produced for the dummy app, while keeping the
#     compiled dependencies. `COPY` preserves source mtimes from the host,
#     which can make Cargo believe the dummy build is still up to date. If we
#     only overwrite `src`, the dummy binary can therefore be served forever.
RUN rm -rf src /app/target/dx && \
    find /app/target -type f -name 'leaderboule*' -delete && \
    find /app/target -type d -name 'leaderboule*' -prune -exec rm -rf {} +

# 11. Copy the real source and make sure Cargo sees it as newer than the
#     dependency build.
COPY . .

RUN find src -exec touch {} + && \
    touch Cargo.toml Cargo.lock Dioxus.toml

# 12. Build the real application, then sanity-check that the produced server
#     and wasm are the real app and not the dependency-cache dummy.
RUN dx bundle --web --release && \
    mkdir -p /app/dist && \
    cp -a /app/target/dx/leaderboule/release/web/. /app/dist/ && \
    test -s /app/dist/public/landing.html && \
    test -s /app/dist/public/style.css && \
    test -s /app/dist/public/theme-init.js && \
    grep -aq "Tu pourras entrer une nouvelle partie" /app/dist/server && \
    grep -aq "Nouvelle partie" /app/dist/public/assets/*.wasm

# -------------------------
# --- STAGE 2 : runtime ---
# -------------------------

# 1. Still Debian 13 (trixie) for runtime — image épinglée par digest
FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 AS runtime

# 2. Install runtime libraries needed by reqwest (rustls) and curl for HEALTHCHECK
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -m -u 10001 -s /bin/sh appuser

# 3. Change directory
WORKDIR /usr/local/app

# 4. Copy files from the builder stage to the runtime stage
COPY --from=builder --chown=appuser:appuser /app/dist /usr/local/app

# 4b. Vérifie à la construction de l'image que les assets statiques critiques
#     sont présents (sinon la page d'accueil renverrait un fallback 200 silencieux)
RUN test -s /usr/local/app/public/landing.html && \
    test -s /usr/local/app/public/style.css && \
    test -s /usr/local/app/public/theme-init.js

# 5. Create the appuser user
USER appuser

# 6. Define PORT Variable
ENV PORT=8080

# 7. Define IP Variable
ENV IP=0.0.0.0

# 8. Exposes the 8080 port 
EXPOSE 8080

# 9. Exposes the executable of the server
ENTRYPOINT [ "/usr/local/app/server" ]

# 10. Healthcheck de disponibilité après initialisation/migrations
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --retries=3 \
    CMD curl -fsS http://localhost:8080/healthz || exit 1
