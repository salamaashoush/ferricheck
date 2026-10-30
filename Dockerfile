# syntax=docker/dockerfile:1.7
# One image, two roles: `ferricheck serve` for the control plane and
# `ferricheck runner` for a location. The runner needs ferridriver and its
# browsers for browser checks; the control plane ignores them.

FROM rust:1-bookworm AS build
# The runner drives `ferridriver test` and `ferridriver run` with options
# (`--no-inherit`, `[scripting].allowEnv`) newer than the last crates.io
# release, so it is built from a pinned commit.
ARG FERRIDRIVER_REV=f74755e8b47f6d3b152adfb37fa8af5a68d6c76b
WORKDIR /src
ENV SQLX_OFFLINE=true
# ferridriver's `release` profile (fat LTO, one codegen unit) needs more
# memory than a typical builder has; `release-fast` is its thin-LTO profile.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo install --locked --profile release-fast --root /tools \
      --git https://github.com/salamaashoush/ferridriver --rev "$FERRIDRIVER_REV" ferridriver-cli
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release -p ferricheck && cp target/release/ferricheck /ferricheck

# Ubuntu 24.04 is the distribution ferridriver verifies Chromium's
# libraries against; the bookworm-built binaries run on its newer glibc.
FROM ubuntu:24.04
# ffmpeg encodes the video a browser check keeps; without it ferridriver
# records none.
# The fonts and their rendering settings are part of what a screenshot
# baseline is valid for, the same as in the job image.
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tini ffmpeg fontconfig \
      fonts-liberation fonts-dejavu-core fonts-noto-core fonts-noto-cjk fonts-noto-color-emoji \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --create-home --uid 10001 ferricheck
COPY docker/fonts.conf /etc/fonts/local.conf
COPY --from=build /ferricheck /usr/local/bin/ferricheck
COPY --from=build /tools/bin/ferridriver /usr/local/bin/ferridriver
# Browsers and their system libraries, for runners, and axe-core, the
# engine accessibility checks run in the page. Installed as root (the
# libraries come from apt) into a cache the unprivileged user can read.
ENV XDG_CACHE_HOME=/opt/cache
RUN apt-get update && ferridriver install --with-deps chromium axe && chmod -R a+rX /opt/cache && rm -rf /var/lib/apt/lists/*
USER ferricheck
ENV FERRICHECK_BIND=0.0.0.0:8080 FERRICHECK_STORAGE=file:///home/ferricheck/artifacts
EXPOSE 8080
ENTRYPOINT ["tini", "--", "ferricheck"]
CMD ["serve"]
