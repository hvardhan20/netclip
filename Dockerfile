FROM rust:1.96-bookworm AS build
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY web ./web
RUN CARGO_HTTP_MULTIPLEXING=false cargo build --release --locked

FROM debian:bookworm-slim
RUN mkdir /data && chown 10001:10001 /data
COPY --from=build /build/target/release/netclip /usr/local/bin/netclip
ENV NETCLIP_BIND=0.0.0.0:8081 NETCLIP_DATA_DIR=/data
USER 10001:10001
EXPOSE 8081
ENTRYPOINT ["/usr/local/bin/netclip"]
