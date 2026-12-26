# Temporary, #130. The largest memory of each compiler, the largest sum, and the most compilers at once.
import glob, json, sys, time

out, started, peak = sys.argv[1], time.time(), {}
best = {"sum_gib": 0.0, "compilers": 0}
while True:
    total = count = 0
    for path in glob.glob("/proc/[0-9]*/status"):
        try:
            text = open(path).read()
            name = text.split("\n", 1)[0].split("\t")[1]
            if name not in ("cc1plus", "cc1", "f951", "lto1", "rustc"):
                continue
            args = open(path.replace("status", "cmdline")).read().split("\0")
        except (OSError, IndexError):
            continue
        field = {l.split(":")[0]: l.split()[1] for l in text.splitlines() if l.startswith("Vm")}
        if "VmHWM" not in field:
            continue
        file = next((a for a in args if a.endswith((".cpp", ".cc", ".c", ".cxx", ".f", ".f90"))), "?")
        key = name + " " + file
        peak[key] = max(peak.get(key, 0), int(field["VmHWM"]) / 1048576)
        total += int(field["VmRSS"]) / 1048576
        count += 1
    for scope in glob.glob("/sys/fs/cgroup/system.slice/docker-*.scope"):
        try:
            limit = open(scope + "/memory.max").read().strip()
            used = int(open(scope + "/memory.peak").read()) / 1073741824
            kills = int(open(scope + "/memory.events").read().split("oom_kill ")[1].split()[0])
        except (OSError, IndexError, ValueError):
            continue
        if limit != "max":
            best["limited"] = {**best.get("limited", {}), scope[-18:-6]: [limit, round(used, 2), kills]}
    best["sum_gib"] = max(best["sum_gib"], total)
    best["compilers"] = max(best["compilers"], count)
    if int((time.time() - started) * 5) % 25 == 0:
        top = sorted(peak.items(), key=lambda i: -i[1])
        json.dump({**best, "files": len(peak), "top": top[:25], "over_1": sum(v > 1 for v in peak.values()), "over_2": sum(v > 2 for v in peak.values())}, open(out, "w"), indent=1)
    time.sleep(0.2)
