# syntax=docker/dockerfile:1.7
# One image, two roles: `ferricheck serve` for the control plane and
# `ferricheck runner` for a location. The runner needs ferridriver and its
# browsers for browser checks; the control plane ignores them.

FROM rust:1-bookworm AS build
WORKDIR /src
ENV SQLX_OFFLINE=true
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release -p ferricheck && cp target/release/ferricheck /ferricheck \
 && cargo install --locked --root /tools ferridriver-cli

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tini && rm -rf /var/lib/apt/lists/* \
 && useradd --create-home --uid 10001 ferricheck
COPY --from=build /ferricheck /usr/local/bin/ferricheck
COPY --from=build /tools/bin/ferridriver /usr/local/bin/ferridriver
USER ferricheck
# Browsers and their system libraries, for runners.
RUN ferridriver install --with-deps chromium || ferridriver install chromium
ENV FERRICHECK_BIND=0.0.0.0:8080 FERRICHECK_STORAGE=file:///home/ferricheck/artifacts
EXPOSE 8080
ENTRYPOINT ["tini", "--", "ferricheck"]
CMD ["serve"]
