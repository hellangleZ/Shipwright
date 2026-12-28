#!/usr/bin/env bash
# Capture a consistent v3 snapshot (including WAL), without copying the running DB file.
set -euo pipefail
source_db="${1:?path to source SQLite database}"
dest="${2:?new absolute snapshot path}"
umask 077
python3 - "$source_db" "$dest" <<'PY'
import os, sqlite3,sys,pathlib
src,dst=sys.argv[1:]
os.close(os.open(dst,os.O_CREAT|os.O_WRONLY|os.O_EXCL,0o600))
with sqlite3.connect(pathlib.Path(src).resolve().as_uri()+'?mode=ro',uri=True) as reader:
    with sqlite3.connect(dst) as writer:
        reader.backup(writer)
        writer.execute('pragma journal_mode=delete')
        assert writer.execute("pragma integrity_check").fetchone()[0]=='ok'
        print('Snapshot verified',dst,os.stat(dst).st_size,'bytes')
PY
sudo chown 10001:10001 "$dest"
sudo chmod 400 "$dest"
