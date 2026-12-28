"""HC exec, python3 -I -B -S. Only the foreground session, never a latest-by-cwd guess."""
import json
import re
import sqlite3
import sys
from pathlib import Path


def snapshot(proc, db):
    with (proc / "cmdline").open("rb") as f:
        raw = f.read(65537)
    if len(raw) > 65536 or not raw.endswith(b"\0"):
        return
    args = raw[:-1].decode().split("\0")
    if Path(args[0]).name != "opencode":
        return
    ids = []
    for i, arg in enumerate(args[1:], 1):
        flag, sep, value = arg.partition("=")
        if flag in ("--fork", "--server", "--standalone", "--", "--prompt"):
            return
        if flag in ("--session", "-s"):
            ids.append(value if sep else args[i + 1])
    if len(ids) != 1 or not re.fullmatch(r"ses_[A-Za-z0-9]{1,128}", ids[0]):
        return
    sid = ids[0]
    if db.is_symlink() or not db.is_file():
        return
    con = sqlite3.connect(db.as_uri() + "?mode=ro", uri=True, timeout=0.2)
    con.execute("PRAGMA query_only=ON")
    con.execute("BEGIN")
    tables = {r[0] for r in con.execute("SELECT name FROM sqlite_master WHERE type='table'")}
    # The service can keep v1 and v2 sessions in the same database.
    matches = []
    for table in ("session_v2", "session"):
        if table in tables:
            row = con.execute(
                "SELECT directory FROM " + table +
                " WHERE id=? AND parent_id IS NULL AND time_archived IS NULL", (sid,)
            ).fetchone()
            if row and row[0] and Path(row[0]).resolve() == (proc / "cwd").resolve(strict=True):
                matches.append(table)
    if len(matches) != 1:
        return
    v2 = matches[0] == "session_v2"
    sql = ("SELECT id,type,data FROM session_message WHERE session_id=? ORDER BY seq DESC"
           if v2 else "SELECT id,'',data FROM message WHERE session_id=? ORDER BY time_created DESC,id DESC")
    lines = []
    size = 0
    for mid, kind, payload in con.execute(sql + " LIMIT 400", (sid,)):
        data = json.loads(payload)
        parts = []
        if v2:
            if "session_part" in tables:
                for typ, value in con.execute(
                    "SELECT type,data FROM session_part WHERE session_id=? AND message_id=? ORDER BY ordinal",
                    (sid, mid)
                ):
                    part = json.loads(value)
                    part.setdefault("type", typ)
                    parts.append(part)
            parts.extend(data.get("content") or [])
        else:
            kind = data.get("role")
            for (value,) in con.execute("SELECT data FROM part WHERE message_id=? ORDER BY id", (mid,)):
                part = json.loads(value)
                if not part.get("synthetic"):
                    parts.append(part)
        if kind not in ("user", "assistant"):
            continue
        fields = {k: data[k] for k in ("modelID", "model", "tokens", "error", "text", "files") if k in data}
        line = json.dumps(dict(kind=kind, data=fields, parts=parts, v2=v2), separators=(",", ":"))
        size += len(line) + 1
        if size > 524288:
            break
        lines.append(line)
    if lines and (proc / "cmdline").read_bytes() == raw:
        print("hc-opencode " + sid)
        print(*reversed(lines), sep="\n")


if __name__ == "__main__":
    snapshot(Path("/proc") / sys.argv[2], Path.home() / ".local/share/opencode/opencode.db")
