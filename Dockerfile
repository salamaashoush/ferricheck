# syntax=docker/dockerfile:1.7
# One image, two roles: `ferricheck serve` for the control plane and
# `ferricheck runner` for a location. The runner needs ferridriver and its
# browsers for browser checks; the control plane ignores them.

# The runner drives `ferridriver test` and `ferridriver run` with options
# (`--no-inherit`, `[scripting].allowEnv`) newer than the last crates.io
# release, so it comes from a pinned commit. ferridriver's CI publishes the
# Linux CLI of each commit on main as an image holding /ferridriver alone.
# One built elsewhere (for the image's architecture and a glibc no newer
# than Ubuntu 24.04's) replaces it: `--build-context ferridriver=<dir>`.
ARG FERRIDRIVER_REV=3fd4ce444e9c00daad1bafeb032cb1eb3d69cac8
FROM ghcr.io/salamaashoush/ferridriver-cli:${FERRIDRIVER_REV} AS ferridriver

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
COPY --from=recipe /src/recipe.json recipe.json
RUN cargo chef cook --locked --profile "$PROFILE" -p ferricheck --recipe-path recipe.json
COPY . .
# The workspace's own build goes with the layer: kept, it would be a layer
# cache entry the size of target/ for every commit.
RUN cargo build --locked --profile "$PROFILE" -p ferricheck \
 && cp "target/$PROFILE/ferricheck" /ferricheck \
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
COPY --from=build /ferricheck /usr/local/bin/ferricheck
COPY --from=ferridriver /ferridriver /usr/local/bin/ferridriver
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
USER ferricheck
ENV FERRICHECK_BIND=0.0.0.0:8080 FERRICHECK_STORAGE=file:///home/ferricheck/artifacts
EXPOSE 8080
ENTRYPOINT ["tini", "--", "ferricheck"]
CMD ["serve"]
