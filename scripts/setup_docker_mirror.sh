#!/usr/bin/env bash
set -euo pipefail

sudo apt-get update -o Acquire::ForceIPv4=true
sudo apt-get install -y docker.io
sudo mkdir -p /etc/docker
cat <<'JSON' | sudo tee /etc/docker/daemon.json >/dev/null
{
  "registry-mirrors": [
    "https://docker.m.daocloud.io",
    "https://docker.1ms.run"
  ]
}
JSON
sudo systemctl enable --now docker
sudo systemctl restart docker
sudo docker info | sed -n '/Registry Mirrors:/,/Live Restore/p'
