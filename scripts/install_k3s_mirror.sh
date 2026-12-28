#!/usr/bin/env bash
set -euo pipefail

sudo mkdir -p /etc/rancher/k3s
cat <<'YAML' | sudo tee /etc/rancher/k3s/registries.yaml >/dev/null
mirrors:
  docker.io:
    endpoint:
      - "https://docker.m.daocloud.io"
      - "https://docker.1ms.run"
YAML

if ! command -v k3s >/dev/null 2>&1; then
  curl -sfL https://get.k3s.io | INSTALL_K3S_EXEC='--disable traefik --write-kubeconfig-mode 644' sh -
fi
sudo systemctl enable --now k3s
sudo k3s kubectl get nodes -o wide
