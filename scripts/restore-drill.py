#!/usr/bin/env python3
"""Backup restore drill: the server's hourly snapshot, the file restic backs up, end to end.

    cargo build -p finances-server
    python3 -I scripts/restore-drill.py

1. Starts the server without a key and fills its database with a few MB, then starts it with one,
   which encrypts the database.
2. Has it take a snapshot every second while rows are written through the API.
3. Checks that the snapshot is encrypted and holds exactly what the live file holds.
4. Restores it as docs/deployment.md says (stop, move the live files away, copy the snapshot in),
   starts the server on it, and checks that it's ready, lost nothing, and takes snapshots again.
"""
import json
import os
import secrets
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(ROOT, "target", "debug", "finances")
PORT = 18097
KEY = secrets.token_hex(32)
FAILED = []


def check(cond, what):
    print(("  ok   " if cond else "  FAIL ") + what)
    if not cond:
        FAILED.append(what)


def read(path):
    """An encrypted database's statements, sorted: a copy may store them in another order.
    `finances copy` fails unless the file passes its integrity check."""
    plain = path + ".plain"
    try:
        subprocess.run([BIN, "copy", "--plain", plain], check=True,
                       env=dict(os.environ, DATABASE_PATH=path, DATABASE_ENCRYPTION_KEY=KEY))
        conn = sqlite3.connect(plain)
        try:
            return sorted(conn.iterdump())
        finally:
            conn.close()
    finally:
        if os.path.exists(plain):
            os.remove(plain)


def count(statements, text):
    return sum(text in s for s in statements)


def holds(path, text):
    with open(path, "rb") as f:
        return text.encode() in f.read()


def start(db, **settings):
    env = dict(os.environ, DATABASE_PATH=db, SNAPSHOT_INTERVAL_SECS="1", AUTH_MODE="none",
               BIND=f"127.0.0.1:{PORT}", RUST_LOG="warn")
    for name in ("INTERNAL_BIND", "DATABASE_ENCRYPTION_KEY", "SNAPSHOT_DIR"):
        env.pop(name, None)
    env.update(settings)
    server = subprocess.Popen([BIN, "serve"], env=env)
    for _ in range(100):
        if server.poll() is not None:
            sys.exit("server exited at startup")
        try:
            urllib.request.urlopen(f"http://127.0.0.1:{PORT}/readyz", timeout=1)
            return server
        except OSError:
            time.sleep(0.1)
    server.kill()
    sys.exit("server did not start")


def stop(server):
    server.terminate()
    server.wait(timeout=10)


def add_merchants(prefix, number):
    for i in range(number):
        urllib.request.urlopen(urllib.request.Request(
            f"http://127.0.0.1:{PORT}/api/labels/merchants",
            data=json.dumps({"name": f"{prefix}-{i}"}).encode(),
            headers={"Content-Type": "application/json", "X-Requested-With": "finances-ui"}), timeout=5)


def main():
    if not os.path.exists(BIN):
        sys.exit("build first: cargo build -p finances-server")
    tmp = tempfile.mkdtemp(prefix="finances-drill-")
    db = os.path.join(tmp, "finances.db")
    backup = os.path.join(tmp, "backup")
    snap = os.path.join(backup, "finances.db")
    server = None
    try:
        print("encrypt: a database of ~6 MB from before DATABASE_ENCRYPTION_KEY")
        server = start(db)
        stop(server)
        conn = sqlite3.connect(db)
        conn.executemany("INSERT INTO users (id, email, name) VALUES (?, ?, ?)",
                         [(f"old-{i}", f"old-{i}@example.test", "x" * 1200) for i in range(5000)])
        conn.commit()
        conn.close()
        check(holds(db, "old-4999@example.test"), "it's readable")
        server = start(db, DATABASE_ENCRYPTION_KEY=KEY, SNAPSHOT_DIR=backup)
        check(not holds(db, "@example.test"), "the server encrypted it")

        print("snapshot: taken every second while rows are written")
        add_merchants("drill", 1500)
        time.sleep(3)  # a snapshot taken after the last write
        stop(server)
        live = read(db)
        check(count(live, "@example.test") == 5000, "the live database has the old rows")
        check(count(live, "'drill-") == 1500, "and the drill's")
        check(not holds(snap, "@example.test") and not holds(snap, "drill-"), "the snapshot is encrypted")
        check(read(snap) == live, "the snapshot matches the live file")

        print("restore: the snapshot in place of the live file")
        restic = os.path.join(tmp, "restic.db")  # what restic would hand back
        shutil.copy(snap, restic)
        old = os.path.join(tmp, "old")
        os.mkdir(old)
        for suffix in ("", "-wal", "-shm"):
            if os.path.exists(db + suffix):
                shutil.move(db + suffix, old)
        shutil.copy(restic, db)
        server = start(db, DATABASE_ENCRYPTION_KEY=KEY, SNAPSHOT_DIR=backup)
        check(True, "the server is ready on the restored file")
        check(read(db) == live, "nothing is missing")
        add_merchants("after", 50)
        time.sleep(3)
        stop(server)
        check(count(read(snap), "'after-") == 50, "new writes are in the next snapshot")
    finally:
        if server:
            server.kill()
        shutil.rmtree(tmp, ignore_errors=True)
    if FAILED:
        sys.exit(f"{len(FAILED)} failed")
    print("\nall passed")


if __name__ == "__main__":
    main()
