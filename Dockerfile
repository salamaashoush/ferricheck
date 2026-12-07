# syntax=docker/dockerfile:1.7
# One image, two binaries: `ferricheck-server` for the control plane (the
# default command, `ferricheck-server serve`), and `ferricheck` for a
# location's runners and tunnel agents (`ferricheck runner`). The runner
# needs ferridriver and its browsers for browser checks, as does the control
# plane's embedded runner; a control plane without one ignores them.

# ferridriver is the release the workspace's ferridriver crates are pinned
# to, the statically linked Linux CLI from its release page, checked against
# the checksum published beside it. One built elsewhere (for the image's
# architecture) replaces it: `--build-context ferridriver=<dir>`.
ARG FERRIDRIVER_VERSION=0.9.0
FROM alpine:3 AS ferridriver
ARG FERRIDRIVER_VERSION
ARG TARGETARCH
RUN case "$TARGETARCH" in \
      amd64) arch=x86_64 ;; \
      arm64) arch=aarch64 ;; \
      *) echo "ferridriver has no Linux release for $TARGETARCH" >&2; exit 1 ;; \
    esac \
 && file="ferridriver-${FERRIDRIVER_VERSION}-${arch}-unknown-linux-musl.tar.gz" \
 && base="https://github.com/salamaashoush/ferridriver/releases/download/v${FERRIDRIVER_VERSION}" \
 && wget -q "$base/$file" "$base/$file.sha256" \
 && sha256sum -c "$file.sha256" \
 && tar -xzf "$file" -C / ferridriver

ARG WLAND_VERSION=0.1.0-261125-0023837
FROM alpine:3 AS wlandr
ARG WLAND_VERSION
ARG TARGETARCH
RUN case "$TARGETARCH" in \
      amd64) arch=x64; sum=6e4a225d530ea4ae60c5a99914239dfdf6ecc3a478b14d49afe55fd674b7966d ;; \
      arm64) arch=arm64; sum=72d7b5d68fdf1d36424e62cab7b478d90e5937715dcbce25dbaf9b58cb9ccb4c ;; \
      *) echo "wlandr has no Linux release for $TARGETARCH" >&2; exit 1 ;; \
    esac \
 && file="wlandr-linux-${arch}.tar.gz" \
 && wget -q "https://github.com/pithings/wland/releases/download/v${WLAND_VERSION}/${file}" \
 && printf '%s  %s\n' "$sum" "$file" | sha256sum -c - \
 && tar -xzf "$file" -C / wlandr \
 && chmod 0755 /wlandr

# The dependencies build in a layer of their own, from a recipe made of the
# manifests alone, so a change to the workspace's code reuses it.
FROM rust:1-bookworm AS chef
RUN cargo install --locked cargo-chef --version 0.1.78
WORKDIR /src

FROM chef AS recipe
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS build
ENV SQLX_OFFLINE=true
# `release-fast` (thin LTO) for a build machine without the memory fat LTO
# takes, such as a laptop's VM.
ARG PROFILE=release
# Server Cargo features: `otel,cloud` keeps live SaaS and OTLP traces working
# out of the box (with self-hosting auto-detected at runtime when Stripe is
# unset). Override to `otel` for a stripped self-hosted-only binary.
ARG CARGO_FEATURES=otel,cloud
COPY --from=recipe /src/recipe.json recipe.json
RUN cargo chef cook --locked --profile "$PROFILE" -p ferricheck --recipe-path recipe.json \
 && cargo chef cook --locked --profile "$PROFILE" -p ferricheck-server --no-default-features --features "$CARGO_FEATURES" --recipe-path recipe.json
COPY . .
# The workspace's own build goes with the layer: kept, it would be a layer
# cache entry the size of target/ for every commit.
RUN cargo build --locked --profile "$PROFILE" -p ferricheck --bins \
 && cargo build --locked --profile "$PROFILE" -p ferricheck-server --no-default-features --features "$CARGO_FEATURES" --bins \
 && cp "target/$PROFILE/ferricheck" "target/$PROFILE/ferricheck-server" / \
 && rm -rf target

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
COPY --from=build /ferricheck /ferricheck-server /usr/local/bin/
COPY --from=ferridriver /ferridriver /usr/local/bin/ferridriver
COPY --from=wlandr /wlandr /usr/local/bin/wlandr
# Browsers and their system libraries, for runners, and axe-core, the
# engine accessibility checks run in the page. Installed as root (the
# libraries come from apt) into a cache the unprivileged user can read.
ENV XDG_CACHE_HOME=/opt/cache
RUN apt-get update && ferridriver install --with-deps chromium axe && chmod -R a+rX /opt/cache && rm -rf /var/lib/apt/lists/*
# The command lines a sandboxed runner makes its jobs' containers with:
# docker (or a Podman socket speaking its API) and kubectl, each from its
# project's signed repository; curl stays for health checks.
ARG KUBERNETES_MINOR=v1.37
RUN apt-get update && apt-get install -y --no-install-recommends curl \
 && install -m 0755 -d /etc/apt/keyrings \
 && curl -fsSL https://download.docker.com/linux/ubuntu/gpg -o /etc/apt/keyrings/docker.asc \
 && curl -fsSL "https://pkgs.k8s.io/core:/stable:/$KUBERNETES_MINOR/deb/Release.key" -o /etc/apt/keyrings/kubernetes.asc \
 && echo "deb [signed-by=/etc/apt/keyrings/docker.asc] https://download.docker.com/linux/ubuntu noble stable" > /etc/apt/sources.list.d/docker.list \
 && echo "deb [signed-by=/etc/apt/keyrings/kubernetes.asc] https://pkgs.k8s.io/core:/stable:/$KUBERNETES_MINOR/deb/ /" > /etc/apt/sources.list.d/kubernetes.list \
 && apt-get update && apt-get install -y --no-install-recommends docker-ce-cli kubectl \
 && rm -rf /var/lib/apt/lists/*
# The commit the image was built from and the newest release that commit
# contains, whose CLI /install.sh installs; CI sets both for every image.
ARG FERRICHECK_BUILD_SHA=
ARG FERRICHECK_CLI_RELEASE=
ENV FERRICHECK_BUILD_SHA=$FERRICHECK_BUILD_SHA FERRICHECK_CLI_RELEASE=$FERRICHECK_CLI_RELEASE
RUN install -d -o ferricheck -g ferricheck /home/ferricheck/artifacts
USER ferricheck
ENV FERRICHECK_BIND=0.0.0.0:8080 FERRICHECK_STORAGE=file:///home/ferricheck/artifacts
EXPOSE 8080
ENTRYPOINT ["tini", "--"]
CMD ["ferricheck-server", "serve"]
