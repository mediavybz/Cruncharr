# Production image: the Rust server with its web page, the .NET program that loads tracks, and
# the media tools.
#
# The page is built once for both architectures. Both programs are cross-built for TARGETARCH on BUILDPLATFORM. The native stage obtains ffmpeg
# and builds Bento4. The final Debian slim stage contains no SDK and no build tools.

ARG RUST_IMAGE=rust:1.100.1-bookworm
ARG DOTNET_SDK_IMAGE=mcr.microsoft.com/dotnet/sdk:8.0.423-bookworm-slim
ARG DEBIAN_IMAGE=debian:bookworm-20260713-slim
ARG FFMPEG_RELEASE=autobuild-2026-12-13-12-49
ARG FFMPEG_VERSION=N-129944-ge061d2c014
ARG FFMPEG_AMD64_SHA256=d336c0659742b30b56a61865791a31a1e5a956089556516f16df95d9196b7b18
ARG FFMPEG_ARM64_SHA256=3ea843850f7c57dee3ac45e54c7290d67535ab289c3096566f0911f85cb94da5
ARG BENTO4_COMMIT=b8c50a078356a1c3444ce0a8744634ed488424a4
ARG BENTO4_SHA256=d8aee66b20b04516de724f0d2146f928d6001fc9f280f5ce14b7858bc90b7889
ARG SOURCE_REVISION

# -- Stage 1: Web page -----------------------------------------------------------
FROM --platform=$BUILDPLATFORM ${RUST_IMAGE} AS page-build
# The version has to be the one of wasm-bindgen in ui/Cargo.toml.
RUN rustup target add wasm32-unknown-unknown \
    && cargo install --locked wasm-bindgen-cli --version 0.2.130
WORKDIR /page-source
COPY Cargo.toml Cargo.lock build.rs ./
COPY src/lib.rs src/main.rs ./src/
COPY ui ./ui
COPY scripts/build-ui.sh ./scripts/
RUN --mount=type=cache,id=cruncharr-registry-page,target=/usr/local/cargo/registry \
    --mount=type=cache,id=cruncharr-target-page,target=/page-source/target \
    sh scripts/build-ui.sh

# -- Stage 2: Rust build --------------------------------------------------------
FROM --platform=$BUILDPLATFORM ${RUST_IMAGE} AS rust-build
ARG TARGETARCH
ARG BUILDARCH
WORKDIR /src
RUN set -eux; \
    case "$TARGETARCH" in \
        amd64) echo x86_64-unknown-linux-gnu > /target-triple; GCC=x86-64-linux-gnu ;; \
        arm64) echo aarch64-unknown-linux-gnu > /target-triple; GCC=aarch64-linux-gnu ;; \
        *) echo "Unsupported target architecture: $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    if [ "$TARGETARCH" != "$BUILDARCH" ]; then \
        apt-get update; \
        apt-get install -y --no-install-recommends "gcc-$GCC" "libc6-dev-$TARGETARCH-cross"; \
    fi; \
    rustup target add "$(cat /target-triple)"
ENV CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc

COPY Cargo.toml Cargo.lock build.rs ./
COPY assets ./assets
COPY --from=page-build /page-source/assets/app ./assets/app
COPY ui ./ui
COPY src/ ./src/
ARG SOURCE_REVISION
RUN --mount=type=cache,id=cruncharr-registry-$TARGETARCH,target=/usr/local/cargo/registry \
    --mount=type=cache,id=cruncharr-target-$TARGETARCH,target=/src/target \
    set -eux; \
    TRIPLE="$(cat /target-triple)"; \
    SOURCE_REVISION="$SOURCE_REVISION" cargo build --release --locked --target "$TRIPLE"; \
    install -D "target/$TRIPLE/release/cruncharr" /out/cruncharr

# -- Stage 3: Program that loads tracks ------------------------------------------
FROM --platform=$BUILDPLATFORM ${DOTNET_SDK_IMAGE} AS fetcher-build
ARG TARGETARCH
ENV DOTNET_CLI_TELEMETRY_OPTOUT=1 \
    DOTNET_NOLOGO=1 \
    NUGET_XMLDOC_MODE=skip
WORKDIR /src
RUN case "$TARGETARCH" in \
        amd64) echo linux-x64 > /rid ;; \
        arm64) echo linux-arm64 > /rid ;; \
        *) echo "Unsupported target architecture: $TARGETARCH" >&2; exit 1 ;; \
    esac

# Restore from stable manifests before copying source so ordinary code changes
# retain the expensive NuGet restore layer.
COPY src/Cruncharr.Core/Cruncharr.Core.csproj src/Cruncharr.Core/
COPY src/Cruncharr.Fetcher/Cruncharr.Fetcher.csproj src/Cruncharr.Fetcher/
RUN dotnet restore src/Cruncharr.Fetcher/Cruncharr.Fetcher.csproj --runtime "$(cat /rid)" \
        -p:PublishSingleFile=true -p:PublishTrimmed=true -p:TrimMode=partial

COPY src/Cruncharr.Core/ src/Cruncharr.Core/
COPY src/Cruncharr.Fetcher/ src/Cruncharr.Fetcher/
RUN dotnet publish src/Cruncharr.Fetcher/Cruncharr.Fetcher.csproj \
        --configuration Release --runtime "$(cat /rid)" --self-contained true --no-restore \
        -p:PublishSingleFile=true -p:PublishTrimmed=true -p:TrimMode=partial \
        --output /out \
    && test ! -e /out/cruncharr-fetcher.dll

# -- Stage 4: Native tools ----------------------------------------------------
# All download/build tools stay in this stage and never reach the final image.
FROM ${DEBIAN_IMAGE} AS native-build
ARG TARGETARCH
ARG FFMPEG_RELEASE
ARG FFMPEG_VERSION
ARG FFMPEG_AMD64_SHA256
ARG FFMPEG_ARM64_SHA256
ARG BENTO4_COMMIT
ARG BENTO4_SHA256
RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates curl xz-utils cmake make g++ \
    && if [ "$TARGETARCH" = "arm64" ]; then \
        FF=linuxarm64; FFMPEG_SHA256="$FFMPEG_ARM64_SHA256"; \
       else \
        FF=linux64; FFMPEG_SHA256="$FFMPEG_AMD64_SHA256"; \
       fi \
    && FFMPEG_ARCHIVE="ffmpeg-${FFMPEG_VERSION}-${FF}-gpl.tar.xz" \
    && echo "Fetching verified BtbN ffmpeg ${FFMPEG_VERSION} ($FF, full GPU support)" \
    && curl -fsSL "https://github.com/BtbN/FFmpeg-Builds/releases/download/${FFMPEG_RELEASE}/${FFMPEG_ARCHIVE}" -o /tmp/ffmpeg.tar.xz \
    && echo "${FFMPEG_SHA256}  /tmp/ffmpeg.tar.xz" | sha256sum -c - \
    && mkdir -p /tmp/ff && tar -xf /tmp/ffmpeg.tar.xz -C /tmp/ff --strip-components=1 \
    && cp /tmp/ff/bin/ffmpeg /tmp/ff/bin/ffprobe /usr/local/bin/ \
    && chmod +x /usr/local/bin/ffmpeg /usr/local/bin/ffprobe \
    && rm -rf /tmp/ff /tmp/ffmpeg.tar.xz \
    && curl -fsSL "https://codeload.github.com/axiomatic-systems/Bento4/tar.gz/${BENTO4_COMMIT}" -o /tmp/bento4.tar.gz \
    && echo "${BENTO4_SHA256}  /tmp/bento4.tar.gz" | sha256sum -c - \
    && mkdir -p /tmp/bento4 \
    && tar -xzf /tmp/bento4.tar.gz -C /tmp/bento4 --strip-components=1 \
    && rm /tmp/bento4.tar.gz \
    && cd /tmp/bento4 && mkdir build && cd build \
    && cmake .. -DCMAKE_BUILD_TYPE=Release \
    && make -j"$(nproc)" \
    && cp /tmp/bento4/build/mp4decrypt /usr/local/bin/ \
    && chmod +x /usr/local/bin/mp4decrypt

# -- Stage 5: Runtime ---------------------------------------------------------
# No curl, xz-utils, compilers, SDK, package manager metadata, or git remain.
FROM ${DEBIAN_IMAGE} AS runtime

# ffmpeg/ffprobe are static. The other programs use glibc/libstdc++ from Debian.
COPY --from=native-build /usr/local/bin/ffmpeg /usr/local/bin/ffprobe /usr/local/bin/mp4decrypt /usr/local/bin/

RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates mkvtoolnix gosu pci.ids tini tzdata \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -u 1000 -m -s /bin/sh cruncharr \
    && mkdir -p /downloads /config /tools /widevine /tmp/cruncharr /app/fonts \
    && chown -R cruncharr:cruncharr /downloads /config /tools /widevine /tmp/cruncharr /app/fonts

WORKDIR /app
COPY --from=rust-build --chmod=0755 /out/cruncharr ./cruncharr
COPY --from=fetcher-build --chmod=0755 /out/cruncharr-fetcher ./fetcher/cruncharr-fetcher
COPY --chmod=0755 docker/entrypoint.sh ./docker-entrypoint.sh

# C.UTF-8 is built into glibc and preserves non-ASCII paths passed to native tools.
ENV LANG=C.UTF-8
ENV LC_ALL=C.UTF-8
ENV CRUNCHYROLL_CONFIG_PATH=/config/cruncharr.yaml
ENV CRUNCHYROLL_OUTPUT_DIR=/downloads
ENV CRUNCHYROLL_TEMP_DIR=/tmp/cruncharr
ENV PATH="/app:/tools:/usr/local/bin:${PATH}"

EXPOSE 8585
VOLUME ["/downloads", "/config", "/tools", "/widevine"]

# Zero-dependency liveness check: port 8585 is 0x2189 in /proc/net/tcp.
HEALTHCHECK --interval=30s --timeout=3s --start-period=30s --retries=3 \
    CMD grep -q ':2189 ' /proc/net/tcp /proc/net/tcp6 2>/dev/null || exit 1

# /app itself stays root-owned (only /app/fonts is user-writable) so the unprivileged
# process cannot replace the programs that the next start would run.
# Starts as root only to align bind-mount ownership, then runs the server through gosu.
ENTRYPOINT ["/usr/bin/tini", "--", "./docker-entrypoint.sh"]
