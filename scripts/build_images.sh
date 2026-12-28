#!/usr/bin/env bash
# Build once. Export SHIPWRIGHT_REGISTRY to publish, otherwise import both images into this k3s node.
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p runtime
tag="v4-$(python3 - <<'PY'
import hashlib,pathlib
h=hashlib.sha256()
for name in ('Cargo.toml','Cargo.lock','Dockerfile','.dockerignore','src','tests','migrations','frontend'):
    p=pathlib.Path(name)
    for path in sorted(p.rglob('*') if p.is_dir() else [p]):
        if path.is_file() and not (set(path.parts)&{'node_modules','.next'}) and not path.name.endswith('.tsbuildinfo') and not path.name.startswith('.env'):
            h.update(str(path).encode()+b'\0'+hashlib.sha256(path.read_bytes()).digest())
print(h.hexdigest()[:16])
PY
)"
registry="${SHIPWRIGHT_REGISTRY:-docker.io/library}"
server="${registry%/}/shipwright-control-plane:$tag"
portal="${registry%/}/cicd-portal-frontend:$tag"
build_context="$(mktemp -d runtime/v4-build.XXXXXXXX)"
trap 'rm -rf -- "$build_context"' EXIT
cp -R Cargo.toml Cargo.lock src tests migrations Dockerfile .dockerignore "$build_context/"
if [[ -n "${CARGO_VENDOR_DIR:-}" ]]; then
  cp -R "$CARGO_VENDOR_DIR" "$build_context/linux-vendor"
  printf '[source.crates-io]\nreplace-with = "vendored-sources"\n\n[source.vendored-sources]\ndirectory = "../linux-vendor"\n' >"$build_context/linux-vendor.toml"
  sed -i '/^COPY Cargo.toml/i COPY linux-vendor /linux-vendor\nCOPY linux-vendor.toml /build/.cargo/config.toml\nENV CARGO_NET_OFFLINE=true' "$build_context/Dockerfile"
fi
sudo docker build -t "$server" "$build_context"
sudo docker build -t "$portal" ./frontend
if [[ -n "${SHIPWRIGHT_REGISTRY:-}" ]]; then
  sudo docker push "$server"
  sudo docker push "$portal"
  server="$(sudo docker image inspect --format '{{index .RepoDigests 0}}' "$server")"
  portal="$(sudo docker image inspect --format '{{index .RepoDigests 0}}' "$portal")"
else
  sudo docker save "$server" "$portal" | sudo k3s ctr images import - >/dev/null
fi
printf 'export SHIPWRIGHT_IMAGE=%q\nexport SHIPWRIGHT_PORTAL=%q\n' "$server" "$portal" > runtime/v4-images.env
cat runtime/v4-images.env
