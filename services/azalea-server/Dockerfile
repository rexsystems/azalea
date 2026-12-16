# syntax=docker/dockerfile:1

FROM rust:1.100-bookworm AS build
WORKDIR /app

# Cache deps when only source changes
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main(){}' > src/main.rs \
  && cargo build --release \
  && rm -rf src

COPY src ./src
COPY migrations ./migrations
ARG AZALEA_BUILD_REVISION=local
ENV AZALEA_BUILD_REVISION=${AZALEA_BUILD_REVISION}
RUN touch src/main.rs && cargo build --release

FROM debian:bookworm-slim
RUN apt-get update \
  && apt-get install -y --no-install-recommends ca-certificates \
  && rm -rf /var/lib/apt/lists/* \
  && useradd --system --home /data --create-home --uid 999 azalea
WORKDIR /data
COPY --from=build /app/target/release/azalea-server /usr/local/bin/azalea-server
USER azalea
ENV AZALEA_DATA_DIR=/data
ENV AZALEA_BIND=0.0.0.0:9482
VOLUME ["/data"]
EXPOSE 9482
CMD ["azalea-server", "serve"]
