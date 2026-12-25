# The Maktab server program. Build from the repository root:
#   docker build -f crates/maktab-server/Dockerfile -t maktab-server .
# It holds no setting and no secret: every setting is given when it starts.
FROM rust:1.100.1-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e AS build
WORKDIR /src
COPY . /repo
# Only the crates the server needs, at the locked versions. `--locked` stops the build when
# image/Cargo.lock does not fit them any more; workspace.sh says how to renew it.
RUN bash /repo/crates/maktab-server/image/workspace.sh /src
RUN cargo build --locked --release -p maktab-server --bin maktab-server

FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/maktab-server /usr/local/bin/maktab-server
USER 65532:65532
ENV PORT=8080
EXPOSE 8080
ENTRYPOINT ["maktab-server"]
CMD ["serve"]
