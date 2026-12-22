#!/usr/bin/env bash
# Ephemeral AWS Cross-Region WAN Benchmark Kit for Arc (ap-south-1 Mumbai <-> us-east-1 Virginia).
#
# Cost profile: 2x t4g.small spot/on-demand ARM64 instances for ~30 minutes + ~2 GB cross-region
# egress = ~$0.25-$1.50 total (well below a $90 credit budget cap).
#
# Safety:
# - Requires explicit --confirm-aws-spend flag so it never launches EC2 instances accidentally.
# - Sets an automatic `trap` to terminate every launched instance and temporary security group
#   on exit, error, or Ctrl-C.
# - Also embeds an OS-level `shutdown -h +90` dead-man switch inside user-data so instances
#   self-terminate even if your laptop loses power or internet!

set -euo pipefail

REGION_A="${REGION_A:-ap-south-1}"
REGION_B="${REGION_B:-us-east-1}"
INSTANCE_TYPE="${INSTANCE_TYPE:-t4g.small}"
PAYLOAD_MIB="${PAYLOAD_MIB:-64}"
CONFIRM=0

for arg in "$@"; do
  case "$arg" in
    --confirm-aws-spend) CONFIRM=1 ;;
    --help|-h)
      echo "Usage: $0 --confirm-aws-spend"
      echo "Env overrides: REGION_A=ap-south-1 REGION_B=us-east-1 INSTANCE_TYPE=t4g.small PAYLOAD_MIB=64"
      exit 0
      ;;
    *)
      echo "Unknown argument: $arg" >&2
      exit 2
      ;;
  esac
done

if [[ "$CONFIRM" -ne 1 ]]; then
  cat <<'EOF'
[dry-run] Pass --confirm-aws-spend to launch ephemeral EC2 benchmark nodes.

Before running for the first time, configure an AWS Budget alert cap at $20 / $50 / $85
(keeping spend strictly under $90 out of a $100 AWS credit):
  AWS Console -> Billing and Cost Management -> Budgets -> Create budget -> Zero-spend / Cost budget.

Estimated cost for one 30-minute cross-region benchmark run:
  - 2x t4g.small (ap-south-1 + us-east-1): ~$0.02/hr each
  - ~2 GB cross-region transfer: ~$0.18
  - Total: < $0.50 per run (with 90-minute OS dead-man auto-shutdown)
EOF
  exit 0
fi

command -v aws >/dev/null 2>&1 || { echo "aws CLI not found" >&2; exit 1; }
command -v jq >/dev/null 2>&1 || { echo "jq not found" >&2; exit 1; }

RUN_TAG="arc-bench-$(date +%Y%m%d-%H%M%S)"
INST_A=""
INST_B=""
SG_A=""
SG_B=""

cleanup() {
  echo "[aws-bench] Cleaning up ephemeral AWS resources ($RUN_TAG)..."
  [[ -n "$INST_A" ]] && aws ec2 terminate-instances --region "$REGION_A" --instance-ids "$INST_A" >/dev/null 2>&1 || true
  [[ -n "$INST_B" ]] && aws ec2 terminate-instances --region "$REGION_B" --instance-ids "$INST_B" >/dev/null 2>&1 || true
  if [[ -n "$INST_A" ]]; then
    aws ec2 wait instance-terminated --region "$REGION_A" --instance-ids "$INST_A" >/dev/null 2>&1 || true
  fi
  if [[ -n "$INST_B" ]]; then
    aws ec2 wait instance-terminated --region "$REGION_B" --instance-ids "$INST_B" >/dev/null 2>&1 || true
  fi
  [[ -n "$SG_A" ]] && aws ec2 delete-security-group --region "$REGION_A" --group-id "$SG_A" >/dev/null 2>&1 || true
  [[ -n "$SG_B" ]] && aws ec2 delete-security-group --region "$REGION_B" --group-id "$SG_B" >/dev/null 2>&1 || true
  echo "[aws-bench] Cleanup complete."
}
trap cleanup EXIT INT TERM

USER_DATA=$(base64 <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
# Dead-man switch: always power off after 90 minutes.
shutdown -h +90 "arc-bench auto-shutdown safety timer"
apt-get update -y
apt-get install -y iperf3 rsync curl jq
EOF
)

resolve_ami() {
  local region="$1"
  aws ssm get-parameter \
    --region "$region" \
    --name /aws/service/canonical/ubuntu/server/24.04/stable/current/arm64/hvm/ebs-gp3/ami-id \
    --query 'Parameter.Value' \
    --output text
}

echo "[aws-bench] Resolving Ubuntu 24.04 ARM64 AMIs in $REGION_A and $REGION_B..."
AMI_A=$(resolve_ami "$REGION_A")
AMI_B=$(resolve_ami "$REGION_B")

echo "[aws-bench] Creating temporary security groups (QUIC UDP + iperf3/rsync benchmark ports)..."
SG_A=$(aws ec2 create-security-group --region "$REGION_A" --group-name "$RUN_TAG-a" --description "Ephemeral Arc WAN bench A" --query 'GroupId' --output text)
SG_B=$(aws ec2 create-security-group --region "$REGION_B" --group-name "$RUN_TAG-b" --description "Ephemeral Arc WAN bench B" --query 'GroupId' --output text)

for pair in "$REGION_A:$SG_A" "$REGION_B:$SG_B"; do
  reg="${pair%%:*}"
  sg="${pair##*:}"
  aws ec2 authorize-security-group-ingress --region "$reg" --group-id "$sg" --protocol udp --port 1024-65535 --cidr 0.0.0.0/0 >/dev/null
  aws ec2 authorize-security-group-ingress --region "$reg" --group-id "$sg" --protocol tcp --port 5201 --cidr 0.0.0.0/0 >/dev/null
  aws ec2 authorize-security-group-ingress --region "$reg" --group-id "$sg" --protocol tcp --port 8730 --cidr 0.0.0.0/0 >/dev/null
  aws ec2 authorize-security-group-ingress --region "$reg" --group-id "$sg" --protocol tcp --port 22 --cidr 0.0.0.0/0 >/dev/null
done

echo "[aws-bench] Launching $INSTANCE_TYPE in $REGION_A ($AMI_A) and $REGION_B ($AMI_B)..."
INST_A=$(aws ec2 run-instances \
  --region "$REGION_A" \
  --image-id "$AMI_A" \
  --instance-type "$INSTANCE_TYPE" \
  --security-group-ids "$SG_A" \
  --instance-initiated-shutdown-behavior terminate \
  --user-data "$USER_DATA" \
  --tag-specifications "ResourceType=instance,Tags=[{Key=Name,Value=$RUN_TAG-a}]" \
  --query 'Instances[0].InstanceId' --output text)

INST_B=$(aws ec2 run-instances \
  --region "$REGION_B" \
  --image-id "$AMI_B" \
  --instance-type "$INSTANCE_TYPE" \
  --security-group-ids "$SG_B" \
  --instance-initiated-shutdown-behavior terminate \
  --user-data "$USER_DATA" \
  --tag-specifications "ResourceType=instance,Tags=[{Key=Name,Value=$RUN_TAG-b}]" \
  --query 'Instances[0].InstanceId' --output text)

aws ec2 wait instance-running --region "$REGION_A" --instance-ids "$INST_A"
aws ec2 wait instance-running --region "$REGION_B" --instance-ids "$INST_B"

IP_A=$(aws ec2 describe-instances --region "$REGION_A" --instance-ids "$INST_A" --query 'Reservations[0].Instances[0].PublicIpAddress' --output text)
IP_B=$(aws ec2 describe-instances --region "$REGION_B" --instance-ids "$INST_B" --query 'Reservations[0].Instances[0].PublicIpAddress' --output text)

echo "[aws-bench] Nodes ready:"
echo "  Node A ($REGION_A): $INST_A ($IP_A)"
echo "  Node B ($REGION_B): $INST_B ($IP_B)"
echo "[aws-bench] Upload your arm64 arcd binary via SSM/SSH, run your ${PAYLOAD_MIB} MiB Arc/iperf3/rsync tests, and press Enter to tear down."
read -r -p "Press Enter when finished to immediately terminate both instances..." _
