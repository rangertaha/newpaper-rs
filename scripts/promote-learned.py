#!/usr/bin/env python3
"""Folds what a running service learned into the models compiled into the
binary.

    scripts/promote-learned.py LEARNED_DIR [--bench BENCH --datasets DIR] [--with-sites]

LEARNED_DIR holds a service's `profiles.json` and `learning/` (copied from
its data folder). Only models that name no site ship by default: the
article classifier goes into resources/model/profiles.json.gz. Per-site
profiles (feeds, URL shapes, body signatures, yields) are merged in only
with --with-sites, for builds never scored on those sites: a build that
knew the sites it is measured on would not be measuring discovery. With --bench (`make promote`
gives it), learning/models/blocks.json replaces resources/model/blocks.json
if it scores no worse than the shipped model on the benchmark sets.
"""
import gzip
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SEED = ROOT / "resources/model/profiles.json.gz"
BLOCKS = ROOT / "resources/model/blocks.json"
# What a site's profile teaches the next run; the rest (latency, fetch
# counts, refusals) is about one run's network.
KEEP_YIELDS = ("articles", "meta_image_wins")
KEEP_MAPS = ("discovery", "url_patterns")
KEEP_COUNTS = ("body_signatures",)


def add_yield(a, b):
    return {
        "tries": a.get("tries", 0) + b.get("tries", 0),
        "hits": a.get("hits", 0) + b.get("hits", 0),
    }


def useful(p):
    return any(p.get(k) for k in KEEP_MAPS + ("selectors",)) or p.get("articles", {}).get("tries", 0) > 0


def slim(p):
    out = {}
    for k in KEEP_YIELDS:
        if k in p:
            out[k] = p[k]
    for k in KEEP_MAPS + KEEP_COUNTS:
        if p.get(k):
            out[k] = p[k]
    for k in ("selectors",):
        if p.get(k):
            out[k] = p[k]
    if p.get("browser_user_agent"):
        out["browser_user_agent"] = True
    if p.get("mean_text_len"):
        out["mean_text_len"] = p["mean_text_len"]
    return out


def merge(old, new):
    out = dict(old)
    for k in KEEP_YIELDS:
        if k in new:
            out[k] = add_yield(old.get(k, {}), new[k])
    for k in KEEP_MAPS:
        m = dict(old.get(k, {}))
        for key, y in new.get(k, {}).items():
            m[key] = add_yield(m.get(key, {}), y)
        if m:
            out[k] = m
    for k in KEEP_COUNTS:
        m = dict(old.get(k, {}))
        for key, n in new.get(k, {}).items():
            m[key] = m.get(key, 0) + n
        if m:
            out[k] = m
    if new.get("selectors"):
        out["selectors"] = {**old.get("selectors", {}), **new["selectors"]}
    if new.get("browser_user_agent"):
        out["browser_user_agent"] = True
    if new.get("mean_text_len"):
        out["mean_text_len"] = new["mean_text_len"]
    return out


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    learned = Path(sys.argv[1])
    seed = {"sites": {}, "model": None}
    if SEED.exists():
        seed = json.loads(gzip.decompress(SEED.read_bytes()))
    new = json.loads((learned / "profiles.json").read_text())
    before = len(seed["sites"])
    sites = new.get("sites", {}) if "--with-sites" in sys.argv else {}
    for site, p in sites.items():
        if not useful(p):
            continue
        p = slim(p)
        seed["sites"][site] = merge(seed["sites"].get(site, {}), p) if site in seed["sites"] else p
    if new.get("model"):
        seed["model"] = new["model"]
    if seed.get("model") is None:
        seed.pop("model", None)
    raw = json.dumps(seed, separators=(",", ":"), sort_keys=True).encode()
    SEED.write_bytes(gzip.compress(raw, 9, mtime=0))
    print(f"profiles: {before} -> {len(seed['sites'])} sites, {SEED.stat().st_size // 1024} KB")
    m = learned / "learning/models/blocks.json"
    if m.exists() and "--bench" in sys.argv:
        bench = sys.argv[sys.argv.index("--bench") + 1]
        data = Path(sys.argv[sys.argv.index("--datasets") + 1])
        shipped = mean_f1(bench, data, "shipped")
        new = mean_f1(bench, data, str(m))
        print(f"body model F1 on the benchmark sets: shipped {shipped:.4f}, learned {new:.4f}")
        # The shipped model trained on these sets, the learned one did not:
        # no worse, beyond noise, is enough.
        if new >= shipped - 0.005:
            shutil.copyfile(m, BLOCKS)
            print(f"body model kept: {json.loads(m.read_text()).get('trained_on', '?')}")
        else:
            print("body model not kept")


SETS = (("sh/ground-truth.json", "sh/html"), ("naeb/articles.json", "naeb/html"))


def mean_f1(bench, data, model):
    scores = []
    for truth, html in SETS:
        out = subprocess.run(
            [bench, "eval", str(data / truth), str(data / html), model],
            capture_output=True, text=True, check=True, env={**os.environ, "PW": "1"},
        ).stdout
        m = re.search(r" F1=([0-9.]+)", out)
        scores.append(float(m.group(1)))
    return sum(scores) / len(scores)


if __name__ == "__main__":
    main()
