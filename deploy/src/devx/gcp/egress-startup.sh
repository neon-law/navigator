#!/bin/bash
set -euo pipefail

# Forward only after the Firm enrolls this host and approves its Tailscale routes.
cat > /etc/sysctl.d/99-tailscale-egress.conf <<'SYSCTL'
net.ipv4.ip_forward = 1
net.ipv6.conf.all.forwarding = 1
SYSCTL
sysctl -p /etc/sysctl.d/99-tailscale-egress.conf

export DEBIAN_FRONTEND=noninteractive
apt-get -o DPkg::Lock::Timeout=120 update
apt-get -o DPkg::Lock::Timeout=120 install -y ca-certificates curl unattended-upgrades
install -d -m 0755 /usr/share/keyrings
curl --retry 3 -fsSL https://pkgs.tailscale.com/stable/debian/bookworm.noarmor.gpg \
    -o /usr/share/keyrings/tailscale-archive-keyring.gpg
curl --retry 3 -fsSL https://pkgs.tailscale.com/stable/debian/bookworm.tailscale-keyring.list \
    -o /etc/apt/sources.list.d/tailscale.list
apt-get -o DPkg::Lock::Timeout=120 update
apt-get -o DPkg::Lock::Timeout=120 install -y tailscale
systemctl enable --now tailscaled.service
systemctl enable --now apt-daily.timer apt-daily-upgrade.timer
tailscale set --auto-update
