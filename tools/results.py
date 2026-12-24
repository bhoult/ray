#!/usr/bin/env python3
"""What the checks said, by name (tools/test-all.sh runs it).

  results.py collect STEP LOG    LOG's checks as lines of a results.txt
  results.py summary DIR         how many of each step came out how, and the
                                 names of those that failed or were not judged
  results.py compare BEFORE AFTER
                                 two runs' failures by name: those only the
                                 second has, those only the first had, and
                                 those both have (each a folder of test-all's
                                 with its results.txt, or such a file)

A results.txt has a check a line: ok, FAIL or slow (not judged: the machine
was too slow), the step, the check's name and what it measured, apart by tabs.
Names, not numbers and not how many: two runs with twelve failures each need
have none in common. compare ends with 1 where the second run fails a check
the first passed.
"""
import os, re, sys

HOW = ("ok", "FAIL", "slow")


def collect(step, path):
    text = open(path, errors="replace").read()
    rows = []
    if step == "unit":
        # (cargo's `test NAME ... ok`, and under `---- NAME stdout ----` what a
        # test printed: that it could not judge something, say)
        said, at = {}, None
        for line in text.splitlines():
            if m := re.match(r"---- (\S+) stdout ----", line):
                at = m[1]
            elif at and line.startswith("not judged: "):
                said.setdefault(at, line)
        for m in re.finditer(r"^test (\S+)(?: - should panic)? \.\.\. (?:.*?)(ok|FAILED)$", text, re.M):
            how = "FAIL" if m[2] == "FAILED" else "slow" if m[1] in said else "ok"
            # (its last panic: one it caught, or another thread's, comes before)
            why = re.findall(rf"^thread '{re.escape(m[1])}'.* panicked at .*\n((?:.+\n){{1,3}})", text, re.M) if how == "FAIL" else []
            rows.append((how, m[1], said.get(m[1], "") or (why[-1] if why else "")))
    elif step == "parity":
        # (a scene that did not render has a line of its own, and none of figures)
        for line in text.splitlines():
            if m := re.match(r"(\S+) +(cpu-gpu .*)", line):
                rows.append(("FAIL" if "** over" in line else "ok", m[1], m[2]))
            elif m := re.match(r"(\S+) \((cpu|gpu)\): (.*)", line):
                rows.append(("FAIL", f"{m[1]} on the {m[2]}", m[3]))
    else:
        for line in text.splitlines():
            # (mcp-check's have their request's number before the name, which
            # moves when a request is added)
            if m := re.match(r"(ok|FAIL|slow) +(?:\d+ )?(.*)", line):
                name, _, what = m[2].partition(" | ")
                rows.append((m[1], name, what))
    for how, name, what in rows:
        print(how, step, name.strip(), " ".join(what.split()), sep="\t")


def read(path):
    if os.path.isdir(path):
        path = os.path.join(path, "results.txt")
    rows = {}
    for line in open(path):
        how, step, name, what = (line.rstrip("\n").split("\t") + ["", "", ""])[:4]
        # (a check that ran twice: the worse of the two)
        if (step, name) not in rows or HOW.index(how) == 1:
            rows[step, name] = (how, what)
    return rows


def listed(rows, keys, title):
    if keys:
        print(title)
    for step, name in keys:
        what = rows[step, name][1]
        print(f"  {step}: {name}" + (f"\n      {what[:300]}" if what else ""))


def summary(path):
    rows = read(path)
    if not rows:
        sys.exit("no check ran")
    for step in dict.fromkeys(s for s, _ in rows):
        n = [sum(h == how for (s, _), (h, _) in rows.items() if s == step) for how in HOW]
        print(f"{step:12} {n[0]:4} ok" + (f", {n[1]} FAILED" if n[1] else "") + (f", {n[2]} not judged" if n[2] else ""))
    listed(rows, [k for k, r in rows.items() if r[0] == "FAIL"], "failed:")
    listed(rows, [k for k, r in rows.items() if r[0] == "slow"], "not judged (these did not pass):")
    n = [sum(r[0] == how for r in rows.values()) for how in HOW]
    print(f"in all: {n[0]} ok, {n[1]} failed, {n[2]} not judged")


def compare(before, after):
    a, b = read(before), read(after)
    failed = lambda rows: {k for k, r in rows.items() if r[0] == "FAIL"}
    was = lambda rows, k: rows[k][0] if k in rows else "not run"
    new = [k for k in b if k in failed(b) - failed(a)]
    gone = [k for k in a if k in failed(a) - failed(b)]
    for keys, rows, other, title in ((new, b, a, "fail only after"), (gone, a, b, "fail only before")):
        print(f"{title}: {len(keys)}")
        for step, name in keys:
            print(f"  {step}: {name}  ({'before' if other is a else 'after'}: {was(other, (step, name))})\n      {rows[step, name][1][:300]}")
    both = [k for k in b if k in failed(a) & failed(b)]
    print(f"fail in both: {len(both)}")
    for step, name in both:
        print(f"  {step}: {name}")
    unjudged = [k for k in b if b[k][0] == "slow" or (k in a and a[k][0] == "slow")]
    print(f"not judged in one or the other: {len(unjudged)}")
    for step, name in unjudged:
        print(f"  {step}: {name}  (before: {was(a, (step, name))}, after: {was(b, (step, name))})")
    missing = [k for k in a if k not in b], [k for k in b if k not in a]
    if any(missing):
        print(f"run only before: {len(missing[0])}, only after: {len(missing[1])}")
    sys.exit(1 if any(was(a, k) == "ok" for k in new) else 0)


if __name__ == "__main__":
    what, args = (sys.argv[1], sys.argv[2:]) if len(sys.argv) > 1 else ("", [])
    todo = {"collect": (collect, 2), "summary": (summary, 1), "compare": (compare, 2)}.get(what)
    if not todo or len(args) != todo[1]:
        sys.exit(__doc__)
    todo[0](*args)
