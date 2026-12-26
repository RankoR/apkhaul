# `docker build .` compiles the program. The release workflow replaces the stage `dist` with the
# files of the release, so that nothing is compiled for a foreign architecture under emulation.

# The Debian release decides which glibc the binaries need, see .github/workflows/build.yml.
FROM rust:1-slim-bookworm@sha256:47145dcd375f5f2a29b245a79009b5a341c6001cf42e9bff5f5e5ab9f4abf16a AS build
ARG TARGETARCH
WORKDIR /src
COPY . .
RUN rustup toolchain install # version from rust-toolchain.toml
RUN cargo build --release --locked --package apkhaul-cli
RUN mkdir -p /dist/empty "/dist/$TARGETARCH" \
  && cp target/release/apkhaul LICENSE crates/apkhaul-core/THIRD_PARTY_LICENSES.md "/dist/$TARGETARCH"

FROM scratch AS dist
COPY --from=build /dist /

# Has the CA certificates and no shell.
FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd
ARG TARGETARCH
LABEL org.opencontainers.image.source="https://github.com/RankoR/apkhaul" \
  org.opencontainers.image.description="Command-line downloader for free Android packages from multiple stores" \
  org.opencontainers.image.licenses="Apache-2.0"
COPY --from=dist /$TARGETARCH/apkhaul /usr/local/bin/
COPY --from=dist /$TARGETARCH/*LICENSE* /usr/share/doc/apkhaul/
# Writable for everyone, because `docker run --user` can name any user.
COPY --from=dist --chmod=777 /empty /cache
COPY --from=dist --chmod=777 /empty /data
# The list of signers is data and not cache, but a single volume is enough for both.
ENV XDG_CACHE_HOME=/cache XDG_DATA_HOME=/cache/data XDG_CONFIG_HOME=/config
WORKDIR /data
ENTRYPOINT ["apkhaul"]
