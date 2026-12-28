#!/usr/bin/env bash
set -euo pipefail

probe() {
  local url="$1"
  echo "-- $url"
  timeout 12 curl -4 -I -L --connect-timeout 5 --max-time 10 "$url" 2>&1 | sed -n '1,10p' || true
}

echo "== PyPI mirrors =="
probe https://pypi.org/simple/fastapi/
probe https://pypi.tuna.tsinghua.edu.cn/simple/fastapi/
probe https://mirrors.aliyun.com/pypi/simple/fastapi/
probe https://pypi.mirrors.ustc.edu.cn/simple/fastapi/

echo "== Docker registry mirrors =="
probe https://registry-1.docker.io/v2/
probe https://docker.m.daocloud.io/v2/
probe https://docker.1ms.run/v2/

echo "== Git endpoints =="
probe https://github.com
probe https://gitlab.com/api/v4/version
probe https://jihulab.com/api/v4/version
