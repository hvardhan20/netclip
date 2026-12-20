FROM rust:1.96-bookworm AS build
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY web ./web
RUN CARGO_HTTP_MULTIPLEXING=false cargo build --release --locked

FROM debian:bookworm-slim
RUN mkdir /data && chown 10001:10001 /data
COPY --from=build /build/target/release/netclip /usr/local/bin/netclip
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
ENV NETCLIP_BIND=0.0.0.0:8081 NETCLIP_DATA_DIR=/data NETCLIP_CONFIG_DIR=/data/cli
USER 10001:10001
EXPOSE 8081
ENTRYPOINT ["/usr/local/bin/netclip"]
