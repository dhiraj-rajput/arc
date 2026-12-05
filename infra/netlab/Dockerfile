# Minimal Alpine netns/netem runner image (~15 MB total).
# Build context assumes workspace root (`docker build -f infra/netlab/Dockerfile .`).
FROM alpine:3.21

RUN apk add --no-cache iproute2 nftables ca-certificates \
    && mkdir -p /var/lib/arc \
    && chmod 0755 /var/lib/arc

WORKDIR /var/lib/arc
ENTRYPOINT ["/bin/sh", "-c"]
CMD ["ip -V && tc -V && nft --version"]
