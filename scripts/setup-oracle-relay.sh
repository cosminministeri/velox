#!/usr/bin/env bash
# Velox E2E UDP Relay + P2P Signaling Server — 1-Command Installer for Oracle Cloud Always Free (Ubuntu/Debian)
#
# Usage (on a fresh Oracle Free ARM64 or x86_64 Ubuntu VM):
#   curl -fsSL https://raw.githubusercontent.com/cosminministeri/velox/main/scripts/setup-oracle-relay.sh | sudo bash
#
# Remember to also add Ingress Rules in Oracle Cloud Console (VCN -> Security List):
#   - UDP 47985 (P2P Signaling / STUN)
#   - UDP 47988 (E2E Encrypted UDP Relay RLY1)
set -euo pipefail

if [[ "${EUID}" -ne 0 ]]; then
  echo "Run as root (sudo bash $0)." >&2
  exit 1
fi

export DEBIAN_FRONTEND=noninteractive

SIG_PORT="${VELOX_SIG_PORT:-47985}"
RELAY_PORT="${VELOX_RELAY_PORT:-47988}"
if ! [[ "${SIG_PORT}" =~ ^[1-9][0-9]*$ ]] || (( SIG_PORT < 1 || SIG_PORT > 65535 )); then
  echo "Invalid VELOX_SIG_PORT: ${SIG_PORT} (must be 1..65535)." >&2
  exit 1
fi
if ! [[ "${RELAY_PORT}" =~ ^[1-9][0-9]*$ ]] || (( RELAY_PORT < 1 || RELAY_PORT > 65535 )); then
  echo "Invalid VELOX_RELAY_PORT: ${RELAY_PORT} (must be 1..65535)." >&2
  exit 1
fi
if [[ "${SIG_PORT}" == "${RELAY_PORT}" ]]; then
  echo "VELOX_SIG_PORT and VELOX_RELAY_PORT must be distinct." >&2
  exit 1
fi
INSTALL_DIR="/opt/velox-relay"
BIN_PATH="/usr/local/bin/velox-signaling"
SERVICE_USER="veloxrelay"

echo "[1/5] Installing build toolchain..."
apt-get update -qq
apt-get install -y -qq \
  -o Dpkg::Options::="--force-confdef" \
  -o Dpkg::Options::="--force-confold" \
  build-essential curl git ca-certificates ufw iptables-persistent

if ! command -v cargo >/dev/null 2>&1; then
  echo "[2/5] Installing Rust toolchain..."
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
  export PATH="/root/.cargo/bin:${PATH}"
else
  export PATH="/root/.cargo/bin:${PATH}"
fi

echo "[3/5] Building velox-signaling (release)..."
rm -rf "${INSTALL_DIR}"
git clone --depth 1 https://github.com/cosminministeri/velox.git "${INSTALL_DIR}"
cd "${INSTALL_DIR}"
cargo build --release -p velox-signaling
install -m 0755 "${INSTALL_DIR}/target/release/velox-signaling" "${BIN_PATH}"
rm -rf "${INSTALL_DIR}"

echo "[4/5] Configuring hardened non-root systemd service..."
if ! id -u "${SERVICE_USER}" >/dev/null 2>&1; then
  useradd --system --no-create-home --shell /usr/sbin/nologin "${SERVICE_USER}"
fi

cat >/etc/systemd/system/velox-relay.service <<EOF
[Unit]
Description=Velox P2P Signaling & E2E UDP Relay (RLY1)
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=${SERVICE_USER}
Group=${SERVICE_USER}
ExecStart=${BIN_PATH} --bind 0.0.0.0:${SIG_PORT} --enable-relay --relay-bind 0.0.0.0:${RELAY_PORT}
Restart=always
RestartSec=3
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true
LockPersonality=true
RestrictAddressFamilies=AF_INET AF_INET6
MemoryMax=256M
LimitNOFILE=8192

[Install]
WantedBy=multi-user.target
EOF

systemctl daemon-reload
systemctl enable --now velox-relay.service

echo "[5/5] Opening firewall ports (UDP ${SIG_PORT}, UDP ${RELAY_PORT})..."
if command -v ufw >/dev/null 2>&1 && ufw status | grep -q "Status: active"; then
  ufw allow "${SIG_PORT}/udp" comment "Velox Signaling"
  ufw allow "${RELAY_PORT}/udp" comment "Velox E2E UDP Relay"
fi
iptables -C INPUT -p udp --dport "${SIG_PORT}" -j ACCEPT 2>/dev/null || iptables -I INPUT -p udp --dport "${SIG_PORT}" -j ACCEPT
iptables -C INPUT -p udp --dport "${RELAY_PORT}" -j ACCEPT 2>/dev/null || iptables -I INPUT -p udp --dport "${RELAY_PORT}" -j ACCEPT
netfilter-persistent save >/dev/null 2>&1 || true

PUBLIC_IP="$(curl -fsS --max-time 5 https://api.ipify.org || echo '<YOUR_VM_PUBLIC_IP>')"
echo ""
echo "Velox E2E UDP Relay is LIVE!"
echo "  Status: systemctl status velox-relay --no-pager"
echo "  Set in Velox Settings -> Advanced -> UDP Relay Server:"
echo "    ${PUBLIC_IP}:${RELAY_PORT}"
