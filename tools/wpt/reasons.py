"""Groups the failures in the output of run.py -v by message.

    python tools/wpt/reasons.py events.txt [how many]
"""
import collections
import re
import sys

sys.stdout.reconfigure(encoding="utf-8")
counts, example, page = collections.Counter(), {}, ""
for line in open(sys.argv[1], encoding="utf-8", errors="replace"):
    reason = None
    if line.startswith("/"):
        page = line.split(" ")[0]
        if problem := re.search(r" (HANG|CRASH.*|NORESULT.*)$", line.rstrip()):
            reason = "!! " + problem[1][:100]
    elif line.startswith("    ") and " | " in line:
        reason = re.sub(r"\d+", "N", line.rstrip().split(" | ", 1)[1])[:110]
    if reason:
        counts[reason] += 1
        example.setdefault(reason, page)
for reason, n in counts.most_common(int(sys.argv[2]) if len(sys.argv) > 2 else 20):
    print(f"{n:6} {reason}  <- {example[reason][-70:]}")
