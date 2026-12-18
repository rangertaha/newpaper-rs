#!/usr/bin/env python3
"""Writes one report page per round of the competition with the Go port.

    scripts/round_report.py HARNESS [OUT]

HARNESS is the competition folder (~/news-live): its runs/iteration-N/
folders, history.py, results.md and reviews/. OUT defaults to
docs/competition/rounds. Every round with a run folder gets
round-NN.md, and index.md lists them; pages are rewritten each time, so
run it after every round. Rust builds are described from this
repository's git log.
"""
import glob
import gzip
import json
import os
import re
import subprocess
import sys

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def jsonl_last(path):
    last = None
    try:
        with open(path) as f:
            for line in f:
                if line.strip():
                    last = line
    except OSError:
        return None
    try:
        return json.loads(last) if last else None
    except ValueError:
        return None


def jsonl_all(path):
    out = []
    try:
        with open(path) as f:
            for line in f:
                try:
                    out.append(json.loads(line))
                except ValueError:
                    pass
    except OSError:
        pass
    return out


def load(path):
    try:
        with open(path) as f:
            return json.load(f)
    except (OSError, ValueError):
        return None


def commit(sha):
    """The subject of a Rust build, or of the merged branch's first line."""
    def git(*a):
        r = subprocess.run(["git", "-C", HERE, *a], capture_output=True, text=True)
        return r.stdout.strip() if r.returncode == 0 else ""
    s = git("log", "-1", "--format=%s", sha)
    if s.startswith("Merge pull request"):
        s = git("log", "-1", "--format=%b", sha).splitlines()[0:1]
        s = s[0] if s else ""
    return s


def history(harness):
    """Final counts per round from the harness's history.py table."""
    r = subprocess.run([sys.executable, "-I", os.path.join(harness, "history.py")],
                       capture_output=True, text=True, cwd=harness, timeout=300)
    rows, head = {}, None
    for line in r.stdout.splitlines():
        if not line.startswith("|") or line.startswith("|---"):
            continue
        cells = [c.strip() for c in line.strip().strip("|").split("|")]
        if head is None:
            head = cells
            continue
        m = re.match(r"(\d+)", cells[0])
        if m and "now" not in cells[0]:
            rows[int(m.group(1))] = dict(zip(head, cells))
    return rows


def notes(harness):
    """The harness's own notes for each round, from results.md."""
    try:
        text = open(os.path.join(harness, "results.md")).read()
    except OSError:
        return {}
    out = {}
    for part in re.split(r"(?m)^## ", text)[1:]:
        title, _, body = part.partition("\n")
        m = re.match(r"Iteration (\d+):", title)
        if m:
            out[int(m.group(1))] = (title.strip(), body.strip())
    return out


def num(v):
    if v is None or v == "":
        return "–"
    if isinstance(v, float):
        return f"{v:.3f}" if v < 1 else f"{v:,.1f}"
    if isinstance(v, int):
        return f"{v:,}"
    try:
        return f"{int(v):,}"
    except ValueError:
        return str(v)


def pct(v):
    if v is None:
        return "–"
    return f"{v * 100:.1f}%" if v < 0.1 else f"{v * 100:.0f}%"


def table(rows, head=("", "Go", "Rust")):
    out = ["| " + " | ".join(head) + " |", "|" + "---|" * len(head)]
    out += ["| " + " | ".join(str(c) for c in r) + " |" for r in rows]
    return "\n".join(out)


def peak(rows, key):
    vals = [r.get(key) for r in rows if isinstance(r.get(key), (int, float))]
    return max(vals) if vals else None


def report(harness, run, n, hist, note):
    m = os.path.join(run, "metrics")
    started = open(os.path.join(run, "started.txt")).read() if os.path.exists(
        os.path.join(run, "started.txt")) else ""
    builds = re.search(r"go (\w+), rs (\w+)", started)
    go_b, rs_b = (builds.group(1), builds.group(2)) if builds else ("?", "?")
    t0 = re.search(r"started (\S+)", started)
    it = jsonl_last(os.path.join(m, "iterations.jsonl")) or {}
    h = hist.get(n, {})
    lines = [f"# Round {n}", ""]
    lines.append(f"Started {t0.group(1) if t0 else '?'} UTC. Go `{go_b}`, Rust `{rs_b}`"
                 + (f": {commit(rs_b)}" if commit(rs_b) else "") + ".")
    lines += ["", "## Collection", ""]
    rows = [
        ("Articles", num(h.get("Go articles", it.get("go_articles"))),
         num(h.get("Rust articles", it.get("rs_articles")))),
        ("Sites with articles", num(h.get("Go sites")), num(h.get("Rust sites"))),
        ("Sites live / dead", f"{num(it.get('go_live'))} / {num(it.get('go_dead'))}",
         f"{num(it.get('rs_live'))} / {num(it.get('rs_dead'))}"),
        ("Domains where it got more", num(it.get("go_more")), num(it.get("rs_more"))),
        ("Sites only it got articles from", num(it.get("go_only_sites")),
         num(it.get("rs_only_sites"))),
    ]
    lines.append(table(rows))
    if it.get("both_decided"):
        lines += ["", f"Both decided {num(it['both_decided'])} of {num(it.get('domains'))} "
                  f"sites and agreed on {num(it.get('agree'))}."]
    errs = [(k, it.get("go_errors") or {}, it.get("rs_errors") or {}) for k in
            sorted(set(it.get("go_errors") or {}) | set(it.get("rs_errors") or {}))]
    if errs:
        lines += ["", "Why sites were judged dead:", "",
                  table([(k, num(g.get(k)), num(r.get(k))) for k, g, r in errs],
                        ("cause", "Go", "Rust"))]

    score = {}
    try:
        for line in open(os.path.join(m, "score.log")):
            c = line.split()
            if c and c[0] in ("go", "rs") and len(c) >= 9:
                score[c[0]] = c
    except OSError:
        pass
    if score:
        g, r = score.get("go"), score.get("rs")
        f = lambda s, i: s[i] if s else "–"
        lines += ["", "## Liveness against the neutral probe", "",
                  table([("Sites decided (of 300)", f(g, 2), f(r, 2)),
                         ("Accuracy", f(g, 7), f(r, 7)),
                         ("Dead sites found", f(g, 8), f(r, 8))])]

    q = sorted(glob.glob(os.path.join(m, "quality-*.json")))
    q = load(q[-1]) if q else None
    if q and q.get("tools"):
        G = q["tools"].get("go", {}).get("summary", {})
        R = q["tools"].get("rs", {}).get("summary", {})
        lines += ["", "## Article quality", "",
                  f"{q.get('n', 40)} random articles per tool, fetched again and compared "
                  "with trafilatura.", "",
                  table([(k, num(G.get(k)), num(R.get(k))) for k in
                         ("title", "body", "start", "end", "authors", "date",
                          "junk_per_article")], ("", "Go", "Rust"))]

    e = load(os.path.join(m, "entities.json"))
    if e and e.get("rs"):
        G, R = e.get("go", {}), e.get("rs", {})
        lines += ["", "## Entities", "",
                  table([
                      ("Entities", num(G.get("entities")), num(R.get("entities"))),
                      ("Per article", num(G.get("entities_per_article")),
                       num(R.get("entities_per_article"))),
                      ("Articles with entities", pct(G.get("with_any_share")),
                       pct(R.get("with_any_share"))),
                      ("With an author", pct(G.get("with_author_share")),
                       pct(R.get("with_author_share"))),
                      ("With a publisher", pct(G.get("with_publisher_share")),
                       pct(R.get("with_publisher_share"))),
                      ("Mentions linked to Wikidata", pct(G.get("linked_share")),
                       pct(R.get("linked_share"))),
                      ("Duplicate share", pct(G.get("dup_share")), pct(R.get("dup_share"))),
                      ("Junk in the top 200", num(G.get("junk_top200")),
                       num(R.get("junk_top200"))),
                  ])]
        bt = sorted(set(G.get("by_type") or {}) | set(R.get("by_type") or {}))
        if bt:
            lines += ["", table([(t, num((G.get("by_type") or {}).get(t)),
                                  num((R.get("by_type") or {}).get(t))) for t in bt],
                                ("type", "Go", "Rust"))]
    rev = os.path.join(harness, "reviews", f"iteration-{n}")
    cg, cr = load(os.path.join(rev, "claude-go.json")), load(os.path.join(rev, "claude-rs.json"))
    if cg or cr:
        cg, cr = cg or {}, cr or {}
        lines += ["", "Judged by an independent Claude reviewer "
                  f"({cr.get('checked', cg.get('checked', '?'))} entities per tool):", "",
                  table([("Name cut right", pct(cg.get("name_ok")), pct(cr.get("name_ok"))),
                         ("Type right", pct(cg.get("type_ok")), pct(cr.get("type_ok"))),
                         ("Type right, top entities", pct(cg.get("top_type_ok")),
                          pct(cr.get("top_type_ok"))),
                         ("Type right, random entities", pct(cg.get("random_type_ok")),
                          pct(cr.get("random_type_ok")))])]

    pg, pr = jsonl_all(os.path.join(m, "process-go.jsonl")), jsonl_all(
        os.path.join(m, "process-rs.jsonl"))
    sysrows = jsonl_all(os.path.join(m, "system.jsonl"))
    if pg or pr:
        cpu = lambda rows: (rows[-1].get("cpu_s") if rows else None)
        lines += ["", "## Resources", "",
                  table([("Peak memory (MB)", num(peak(pg, "vmhwm_mb")), num(peak(pr, "vmhwm_mb"))),
                         ("CPU time (s)", num(cpu(pg)), num(cpu(pr))),
                         ("Peak threads", num(peak(pg, "threads")), num(peak(pr, "threads")))])]
        if sysrows:
            lines += ["", f"Machine load peaked at {num(peak(sysrows, 'load1'))}; least free "
                      f"memory {num(min((r['mem_available_mb'] for r in sysrows if 'mem_available_mb' in r), default=None))} MB."]

    if n in note:
        title, body = note[n]
        lines += ["", "## Notes from the harness", "", f"*{title}*", "", body]
    lines.append("")
    return "\n".join(lines)


def main():
    harness = os.path.expanduser(sys.argv[1] if len(sys.argv) > 1 else "~/news-live")
    out = sys.argv[2] if len(sys.argv) > 2 else os.path.join(HERE, "docs", "competition", "rounds")
    os.makedirs(out, exist_ok=True)
    hist, note = history(harness), notes(harness)
    runs = sorted(glob.glob(os.path.join(harness, "runs", "iteration-*")),
                  key=lambda p: int(re.search(r"(\d+)$", p).group(1)))
    names = []
    for run in runs:
        n = int(re.search(r"(\d+)$", run).group(1))
        name = f"round-{n:02d}"
        with open(os.path.join(out, name + ".md"), "w") as f:
            f.write(report(harness, run, n, hist, note))
        names.append(name)
    with open(os.path.join(out, "index.md"), "w") as f:
        f.write("# Round reports\n\nOne page per hourly round, written from the "
                "harness's data by `scripts/round_report.py`.\n\n"
                "```{toctree}\n:maxdepth: 1\n\n" + "\n".join(names) + "\n```\n")
    print(f"{len(names)} rounds written to {out}")


if __name__ == "__main__":
    main()
