# syntax=docker/dockerfile:1
# Build from the repo root:  docker build -f deploy/docker/Dockerfile -t kairox .

# ---- frontend ----
FROM node:24-bookworm-slim AS ui
WORKDIR /src/frontend
COPY frontend/package.json frontend/package-lock.json ./
RUN npm ci
COPY frontend/ ./
RUN npm run build

# ---- backend ----
FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p kairox-server \
 && cp target/release/kairox /usr/local/bin/kairox

# ---- runtime ----
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tini \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --home-dir /var/lib/kairox kairox \
 && mkdir -p /etc/kairox /var/lib/kairox /usr/share/kairox \
 && chown kairox:kairox /var/lib/kairox \
 && chmod 0750 /var/lib/kairox
COPY --from=build /usr/local/bin/kairox /usr/bin/kairox
COPY --from=ui /src/frontend/dist /usr/share/kairox/ui
COPY deploy/config/kairox.toml /etc/kairox/kairox.toml
USER kairox
VOLUME ["/var/lib/kairox"]
EXPOSE 8080
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/bin/kairox"]
CMD ["--config", "/etc/kairox/kairox.toml"]
