# syntax=docker/dockerfile:1.7
# One image, two roles: `ferricheck serve` for the control plane and
# `ferricheck runner` for a location. The runner needs ferridriver and its
# browsers for browser checks; the control plane ignores them.

# The runner drives `ferridriver test` and `ferridriver run` with options
# (`--no-inherit`, `[scripting].allowEnv`) newer than the last crates.io
# release, so it is built from a pinned commit. A ferridriver built
# elsewhere (for the image's architecture and a glibc no newer than Ubuntu
# 24.04's) replaces this stage: `--build-context ferridriver=<dir>`.
FROM rust:1-bookworm AS ferridriver
ARG FERRIDRIVER_REV=5e80d0948c3a325e4e6e8713dfb03ccee162089e
# ferridriver's `release` profile (fat LTO, one codegen unit) needs more
# memory than a typical builder has; `release-fast` is its thin-LTO profile.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo install --locked --profile release-fast --root /tools \
      --git https://github.com/salamaashoush/ferridriver --rev "$FERRIDRIVER_REV" ferridriver-cli \
 && mv /tools/bin/ferridriver /ferridriver

FROM rust:1-bookworm AS build
WORKDIR /src
ENV SQLX_OFFLINE=true
# `release-fast` (thin LTO) for a build machine without the memory fat LTO
# takes, such as a laptop's VM.
ARG PROFILE=release
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --locked --profile "$PROFILE" -p ferricheck && cp "target/$PROFILE/ferricheck" /ferricheck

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
