# syntax=docker/dockerfile:1.7
# Multi-target image build sharing one cargo-chef dependency cache across four
# slim/focused runtime targets:
#
#   --target server    Control plane / gateway / migrate (slim, no browsers, no docker/kubectl)
#   --target runner    Sandboxed runner daemon (docker-ce-cli + kubectl, no browsers)
#   --target tunnel    Private-network outbound tunnel agent (~25 MB)
#   --target selfhost  All-in-one single-box server + embedded runner + Chromium (default)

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

FROM alpine:3 AS wlandr
ARG WLAND_VERSION=0.1.0-261125-0023837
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
# manifests alone, so a change to the workspace's code reuses it across all
# runtime targets. Prebuilt cargo-chef + lld avoids compiling cargo-chef from
# source and cuts Rust link times by 3-5x on both amd64 and arm64.
FROM lukemathwalker/cargo-chef:latest-rust-1-bookworm AS chef
RUN apt-get update && apt-get install -y --no-install-recommends clang lld \
 && rm -rf /var/lib/apt/lists/*
ENV CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=clang \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=clang \
    RUSTFLAGS="-C link-arg=-fuse-ld=lld"
WORKDIR /src

FROM chef AS recipe
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

# Default to `release-fast` (opt-level 3, thin LTO, 16 codegen units, strip) so
# container builds finish in minutes instead of ~60m of single-threaded fat LTO;
# pass `--build-arg PROFILE=release` for fat LTO when desired.
FROM chef AS cook
ENV SQLX_OFFLINE=true
ARG PROFILE=release-fast
COPY --from=recipe /src/recipe.json recipe.json
RUN cargo chef cook --locked --profile "$PROFILE" --no-default-features \
      -p ferricheck-tunnel -p ferricheck-runner -p ferricheck-server \
      --features ferricheck-server/otel,ferricheck-server/embedded-runner \
      --recipe-path recipe.json

# Builds the three split binaries (`server`, `runner`, `tunnel`) in one parallel
# Cargo invocation. `selfhost` (embedded runner) builds in its own stage below
# so `server`/`runner`/`tunnel` targets never pay to compile it.
FROM cook AS build-core
ARG PROFILE=release-fast
COPY . .
RUN cargo build --locked --profile "$PROFILE" --no-default-features \
      -p ferricheck-tunnel -p ferricheck-runner -p ferricheck-server \
      --features ferricheck-server/otel \
 && cp "target/$PROFILE/ferricheck-server" /ferricheck-server \
 && cp "target/$PROFILE/ferricheck-runner" /ferricheck-runner \
 && cp "target/$PROFILE/ferricheck-tunnel" /ferricheck-tunnel \
 && rm -rf target

FROM cook AS build-selfhost
ARG PROFILE=release-fast
COPY . .
RUN cargo build --locked --profile "$PROFILE" --no-default-features \
      -p ferricheck-server --bin ferricheck-server \
      --features ferricheck-server/otel,ferricheck-server/embedded-runner \
 && cp "target/$PROFILE/ferricheck-server" /ferricheck-server-selfhost \
 && rm -rf target

# ---------------------------------------------------------------------------
# Target 1: server — slim control plane / session gateway / migrate binary.
# No Chromium, ffmpeg, fonts, docker-ce-cli, kubectl, or curl.
# ---------------------------------------------------------------------------
FROM debian:bookworm-slim AS server
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tini \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --create-home --uid 10001 ferricheck
COPY --from=build-core /ferricheck-server /usr/local/bin/ferricheck-server
# The commit the image was built from and the newest release that commit
# contains, whose CLI /install.sh installs; CI sets both for every image.
ARG FERRICHECK_BUILD_SHA=
ARG FERRICHECK_CLI_RELEASE=
ENV FERRICHECK_BUILD_SHA=$FERRICHECK_BUILD_SHA FERRICHECK_CLI_RELEASE=$FERRICHECK_CLI_RELEASE
RUN install -d -o ferricheck -g ferricheck /home/ferricheck/artifacts
USER ferricheck
ENV FERRICHECK_BIND=0.0.0.0:8080 FERRICHECK_STORAGE=file:///home/ferricheck/artifacts
EXPOSE 8080
ENTRYPOINT ["/usr/bin/tini", "--", "ferricheck-server"]
CMD ["serve"]

# ---------------------------------------------------------------------------
# Target 2: runner — sandboxed runner daemon with docker-ce-cli and kubectl.
# No Chromium, ffmpeg, fonts, or ferricheck-server.
# ---------------------------------------------------------------------------
FROM debian:bookworm-slim AS runner
ARG KUBERNETES_MINOR=v1.37
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tini curl \
 && install -m 0755 -d /etc/apt/keyrings \
 && curl -fsSL https://download.docker.com/linux/debian/gpg -o /etc/apt/keyrings/docker.asc \
 && curl -fsSL "https://pkgs.k8s.io/core:/stable:/$KUBERNETES_MINOR/deb/Release.key" -o /etc/apt/keyrings/kubernetes.asc \
 && echo "deb [signed-by=/etc/apt/keyrings/docker.asc] https://download.docker.com/linux/debian bookworm stable" > /etc/apt/sources.list.d/docker.list \
 && echo "deb [signed-by=/etc/apt/keyrings/kubernetes.asc] https://pkgs.k8s.io/core:/stable:/$KUBERNETES_MINOR/deb/ /" > /etc/apt/sources.list.d/kubernetes.list \
 && apt-get update && apt-get install -y --no-install-recommends docker-ce-cli kubectl \
 && apt-get purge -y --auto-remove curl \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --create-home --uid 10001 ferricheck
COPY --from=build-core /ferricheck-runner /usr/local/bin/ferricheck-runner
USER ferricheck
EXPOSE 9465
ENTRYPOINT ["/usr/bin/tini", "--", "ferricheck-runner"]
CMD ["run"]

# ---------------------------------------------------------------------------
# Target 3: tunnel — minimal outbound private-network tunnel agent.
# ---------------------------------------------------------------------------
FROM debian:bookworm-slim AS tunnel
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tini \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --create-home --uid 10001 ferricheck
COPY --from=build-core /ferricheck-tunnel /usr/local/bin/ferricheck-tunnel
USER ferricheck
ENTRYPOINT ["/usr/bin/tini", "--", "ferricheck-tunnel"]

# ---------------------------------------------------------------------------
# Target 4 (default): selfhost — all-in-one server with embedded runner,
# ferridriver, wlandr, Chromium, axe-core, ffmpeg, and baseline fonts.
# Ubuntu 24.04 is the distribution ferridriver verifies Chromium's libraries
# against; the bookworm-built binary runs on its newer glibc.
# ---------------------------------------------------------------------------
FROM ubuntu:24.04 AS selfhost
# ffmpeg encodes the video a browser check keeps; without it ferridriver
# records none. The fonts and their rendering settings are part of what a
# screenshot baseline is valid for, the same as in the job image.
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tini ffmpeg fontconfig \
      fonts-liberation fonts-dejavu-core fonts-noto-core fonts-noto-cjk fonts-noto-color-emoji \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --create-home --uid 10001 ferricheck
COPY docker/fonts.conf /etc/fonts/local.conf
COPY --from=build-selfhost /ferricheck-server-selfhost /usr/local/bin/ferricheck-server
COPY --from=ferridriver /ferridriver /usr/local/bin/ferridriver
COPY --from=wlandr /wlandr /usr/local/bin/wlandr
# Browsers and their system libraries for the embedded runner, and axe-core
# for accessibility checks. Installed as root into a read-only shared path
# matching Dockerfile.sandbox.
ENV FERRIDRIVER_BROWSERS_PATH=/opt/ferridriver
RUN apt-get update && ferridriver install --with-deps chromium axe \
 && chmod -R a+rX,go-w /opt/ferridriver && rm -rf /var/lib/apt/lists/*
# The commit the image was built from and the newest release that commit
# contains, whose CLI /install.sh installs; CI sets both for every image.
ARG FERRICHECK_BUILD_SHA=
ARG FERRICHECK_CLI_RELEASE=
ENV FERRICHECK_BUILD_SHA=$FERRICHECK_BUILD_SHA FERRICHECK_CLI_RELEASE=$FERRICHECK_CLI_RELEASE
RUN install -d -o ferricheck -g ferricheck /home/ferricheck/artifacts
USER ferricheck
ENV FERRICHECK_BIND=0.0.0.0:8080 FERRICHECK_STORAGE=file:///home/ferricheck/artifacts
EXPOSE 8080
ENTRYPOINT ["/usr/bin/tini", "--", "ferricheck-server"]
CMD ["serve", "--embedded-runner"]
