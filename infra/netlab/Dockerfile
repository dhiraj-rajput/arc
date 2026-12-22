FROM node:22-bookworm-slim AS node22

# Multi-network Arc Netlab runtime image (Ubuntu 24.04 for exact glibc parity with ubuntu-latest CI builds).
# Build: docker build -f infra/netlab/Dockerfile -t arc-netlab:local infra/netlab
FROM ubuntu:24.04

ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates \
        curl \
        iperf3 \
        iproute2 \
        libstdc++6 \
        nftables \
        openssl \
        procps \
        rsync \
    && rm -rf /var/lib/apt/lists/* \
    && mkdir -p /var/lib/arc /opt/arc/bin /opt/arc/cli \
    && chmod 0755 /var/lib/arc /opt/arc /opt/arc/bin /opt/arc/cli

COPY --from=node22 /usr/local/bin/node /usr/local/bin/node

WORKDIR /var/lib/arc
ENTRYPOINT ["/bin/sh", "-c"]
CMD ["ip -V && tc -V && nft --version && node --version"]
