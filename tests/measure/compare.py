"""compare.py FILE...: what was seen in each case, label by label, and whether it is the same."""
import collections
import json
import statistics
import sys

MOUSE = ("mousedown", "mouseup", "click")


def said(row):
    """What a row says, without what differs from run to run."""
    if "said" in row:
        return json.dumps(row["said"], sort_keys=True, ensure_ascii=False)
    log = row["log"]
    downs = [nth for nth, event in enumerate(log) if event[1] == "mousedown"]
    if row["run"].startswith("many."):
        after = log[downs[0]:] if downs else log
        strange = [event[1:] for event in after if event[1] not in MOUSE or event[2:] != [True, "visible"]]
        return json.dumps({"clicks": sum(event[1] == "click" for event in log), "strange": strange})
    # From the last press on; the whole of a page that had none.
    return " ".join(f"{what}:{focus}:{shown}" for _, what, focus, shown in log[downs[-1] if downs else 0:] if what != "state")


def before_press(row):
    log = row.get("log") or []
    downs = [nth for nth, event in enumerate(log) if event[1] == "mousedown"]
    return " ".join(event[1] for event in log[: downs[0]] if event[1] != "state") if downs else ""


cases = collections.defaultdict(lambda: collections.defaultdict(list))
for path in sys.argv[1:]:
    with open(path, encoding="utf8") as lines:
        for line in lines:
            row = json.loads(line)
            cases[".".join(row["run"].split(".")[:3])][row["label"]].append(row)
for case, labels in sorted(cases.items()):
    seen = {label: collections.Counter(map(said, rows)) for label, rows in labels.items()}
    same = len({frozenset(counter) for counter in seen.values()}) == 1
    print(("alone   " if len(seen) == 1 else "same    " if same else "DIFFERS ") + case)
    for label, counter in sorted(seen.items()):
        for what, times in counter.most_common():
            print(f"    {label}: {times}x {what}")
        rows = labels[label]
        for what, times in collections.Counter(filter(None, map(before_press, rows))).items():
            print(f"        before the first press: {times}x {what}")
        holds = [end[0] - start[0] for row in rows for start, end in zip(row.get("log") or [], (row.get("log") or [])[1:]) if start[1] == "mousedown"]
        if holds:
            print(f"        a button was down for {min(holds)} to {max(holds)} ms, {statistics.median(holds)} in the middle")
        for key in ("errors", "worn", "note"):
            for value, times in collections.Counter(json.dumps(row[key], ensure_ascii=False) for row in rows if row.get(key)).items():
                print(f"        {key}: {times}x {value}")
