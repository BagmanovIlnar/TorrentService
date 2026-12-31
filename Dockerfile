# syntax=docker/dockerfile:1
FROM rust:1-bookworm AS build
WORKDIR /src
# CARGO_FEATURES: "sso" для Kerberos SSO (нужны krb5-заголовки)
ARG CARGO_FEATURES=""
# libclang нужен bindgen'у libgssapi-sys (feature sso): в rust:1-bookworm есть krb5-заголовки, но нет LLVM.
# Ставим всегда и до COPY — слой кэшируется и не инвалидируется правками исходников.
RUN apt-get update \
    && apt-get install -y --no-install-recommends libclang-dev \
    && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock build.rs ./
COPY src ./src
# rust-embed читает static/ при компиляции (#[folder = "static"]) — без каталога в stage сборки cargo падает
COPY static ./static
# cargo-кэш (registry + target) переживает пересборки: после первой — ~1 мин вместо ~8
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    mkdir -p /app && if [ -n "$CARGO_FEATURES" ]; then cargo build --release --features "$CARGO_FEATURES"; \
    else cargo build --release; fi \
    && cp target/release/torrent-service /app/torrent-service

FROM debian:bookworm-slim
# curl — healthcheck; ca-certificates — https-трекеры;
# libgssapi-krb5-2 — SPNEGO/Kerberos (нужен при CARGO_FEATURES=sso, но безопасен и без)
RUN apt-get update \
    && apt-get install -y --no-install-recommends curl ca-certificates libgssapi-krb5-2 \
    && rm -rf /var/lib/apt/lists/*
# static/ внутри бинарника (rust-embed): самообновление подменяет только его, JS не должны отставать от API
COPY --from=build /app/torrent-service /app/torrent-service
# самообновление из браузера (Настройки → Обновление) подменяет бинарник: каталог и файл должны быть
# доступны на запись пользователю 65534, иначе rename поверх работающего файла не пройдёт
RUN chown 65534:65534 /app /app/torrent-service
WORKDIR /app
# bind-mount'ы с хоста (state/downloads/keytab) приходят root:root — раздать их сервису может только root,
# поэтому стартуем root'ом, раздаём права и сразу сбрасываем их (setpriv, util-linux).
# /downloads без -R: новое и так создаётся от сервиса, а рекурсия по большому каталогу тормозила бы каждый старт.
# /state с -R: он маленький, а session/ внутри создаёт librqbit от прошлого uid — после смены PUID новый
# .torrent туда не писался («error opening torrent bytes file» PermissionDenied).
# PUID/PGID (по умолчанию 65534/nobody) — ставь как у qBittorrent, если делите с ним каталог загрузок.
# keytab смонтирован ro (права не сменить) — копируем его в /state и переключаем KRB5_KTNAME.
COPY --chmod=755 <<'EOF' /app/entry.sh
#!/bin/sh
U=${PUID:-65534}; G=${PGID:-$U}
mkdir -p /state /downloads && chown "$U:$G" /downloads /app /app/torrent-service && chown -R "$U:$G" /state
[ -f /keytab/torrent.keytab ] && install -o "$U" -g "$G" -m 600 /keytab/torrent.keytab /state/torrent.keytab \
  && export KRB5_KTNAME=FILE:/state/torrent.keytab
exec setpriv --reuid="$U" --regid="$G" --clear-groups /app/torrent-service
EOF
EXPOSE 8280 6882 6882/udp
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s \
  CMD curl -sf http://127.0.0.1:8280/health || exit 1
ENTRYPOINT ["/app/entry.sh"]
