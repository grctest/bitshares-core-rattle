#!/usr/bin/env python3
"""Generate Rattle `.contracts` interfaces for standard-library and workspace crates.

Replicates bazel/proofs.bzl's antt_name/read_by_contracts mapping for the
`rattle contracts` step, using the exact `--logic` list and hashes produced by
_rattle/rattle/bootstrap/steps.sh's `hash_logic`.
"""

import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RATTLE_ROOT = ROOT.parent / "_rattle" / "rattle"
RATTLE = RATTLE_ROOT / "build" / "rattle"
STD_OUT = ROOT / ".build" / "rattle-std"
WS_OUT = ROOT / ".build" / "rattle-workspace"
LIBS = ["core", "os", "access", "heap", "global", "alloc", "std"]


def logic_pairs():
    text = subprocess.run(
        "sed -En '/name = \"(compiler_logic|stated_logic|logic)\",/,/^\\)/ s|.*\"//(.*)\": \"(.*)\",|\\1 \\2|p' "
        "bazel/BUILD.bazel | grep . | "
        "sed 's|^antt:std|antt/lib|; s|^antt:native|antt/lib/native|; s|^antt:reals|antt/lib/reals|; s|^antt:|antt/port/|' | "
        "sed 's|^logic/linux/table|build/call-table|'",
        shell=True, cwd=RATTLE_ROOT, capture_output=True, text=True, check=True,
    ).stdout
    pairs = []
    for line in text.splitlines():
        folder, name = line.split()
        if name == "text" and folder == "antt/port/text":
            folder = "antt/lib/native-text"
        if name not in [n for _, n in pairs]:
            pairs.append((folder, name))
    return pairs


def logic_args():
    args = []
    for folder, name in logic_pairs():
        args += ["--logic", f"{name}={folder if folder.endswith('/src') else folder + '/src'}"]
    return args


def write_hashes(hashes):
    lines = []
    for folder, name in logic_pairs():
        src = RATTLE_ROOT / folder / "src"
        files = sorted(str(f.relative_to(src)) for f in src.rglob("*.antt"))
        r = subprocess.run(["bash", "bazel/hash_library.sh", name, f"{folder}/src"] + files,
                           cwd=RATTLE_ROOT, capture_output=True, text=True, check=True)
        lines.append(r.stdout.rstrip("\n"))
    text = "\n".join(lines) + "\n"
    if not hashes.is_file() or hashes.read_text() != text:
        hashes.write_text(text)


def std_antt(crate):
    base = RATTLE_ROOT / "library" / crate
    args = []
    for f in sorted((base / "specs").rglob("*.antt")):
        args += ["--antt", f"{f.relative_to(base / 'specs')}={f}"]
    proofs = base / "proofs"
    if proofs.is_dir():
        for f in [proofs / "Impls.antt"] + sorted((proofs / "Impls").rglob("*.antt")):
            if f.is_file():
                args += ["--antt", f"../proofs/{f.relative_to(proofs)}={f}"]
    return args


def fresh(out, inputs):
    """True when `out` is at least as new as every input file."""
    if not out.is_file():
        return False
    t = out.stat().st_mtime
    return all(Path(p).is_file() and Path(p).stat().st_mtime <= t for p in inputs)


def run_contracts(crate, root, antt, contract_deps, interface_files, out, logic, hashes):
    inputs = [root, hashes] + sorted(root.parent.rglob("*.rs")) + sorted(root.parent.rglob("*.rt"))
    inputs += [Path(a.split("=", 1)[1]) for a in antt if "=" in a]
    inputs += list(contract_deps)
    # Interface files are rewritten identically by `rattle_build.py`; their
    # mtimes must not invalidate contracts (dependency sources are already
    # covered by their own `.contracts` freshness and compiler hash checks).
    if fresh(out, inputs):
        print(f"KEEP contracts {crate}: {out}")
        return True
    cmd = [str(RATTLE), "contracts", "--crate-name", crate,
           "--library-crates", ",".join(LIBS),
           "--logic-hashes", str(hashes)] + logic
    for dep in interface_files:
        cmd += ["--interface", str(dep[0]), "--codegen-interface", str(dep[1])]
    for dep in contract_deps:
        cmd += ["--contracts", str(dep)]
    cmd += ["--output", str(out)] + antt + [str(root)]
    r = subprocess.run(cmd, cwd=RATTLE_ROOT, capture_output=True, text=True)
    if r.returncode:
        print(f"FAIL contracts {crate}:\n{r.stderr[-3000:]}", file=sys.stderr)
        return False
    print(f"OK   contracts {crate}: {out}")
    return True


def run_theorem(crate, info, contract_deps, interface_files, logic, hashes):
    """Run `rattle theorem` for one crate using its specs/ and proofs/."""
    if not info["root"].is_file():
        print(f"SKIP theorem {crate}: missing root")
        return True
    proof_dir = info["proofs"]
    proof_dir.mkdir(parents=True, exist_ok=True)
    proof_file = proof_dir / "Lib.antt"
    if not proof_file.is_file():
        proof_file.write_text(
            "-- Default proof tactic for this crate.\n"
            "pub from Rattle.core.specs.Lemmas.Auto use auto as default_tactic\n"
        )
    cmd = [str(RATTLE), "theorem", "--crate-name", crate,
           "--library-crates", ",".join(LIBS),
           "--logic-hashes", str(hashes)] + logic
    for module in os.environ.get("RATTLE_UNPROVED_MODULES", "").split(","):
        if module:
            cmd += ["--unproved-module", module]
    for path in interface_files:
        cmd += ["--interface", str(path[0]), "--codegen-interface", str(path[1])]
    for dep in contract_deps:
        cmd += ["--contracts", str(dep)]
    if info["specs"].is_dir():
        for f in sorted(info["specs"].rglob("*.antt")):
            cmd += ["--spec", f"{f.relative_to(info['specs'])}={f}"]
    for f in sorted(proof_dir.rglob("*.antt")):
        cmd += ["--antt", f"{f.relative_to(proof_dir)}={f}"]
    out = WS_OUT / f"{crate}.theorem"
    src = info["root"].parent
    inputs = [info["root"], hashes] + sorted(src.rglob("*.rs")) + sorted(src.rglob("*.rt"))
    inputs += list(contract_deps) + list(proof_dir.rglob("*.antt"))
    if info["specs"].is_dir():
        inputs += list(info["specs"].rglob("*.antt"))
    if fresh(out, inputs) and "--force" not in sys.argv:
        print(f"KEEP theorem {crate}: {out} ({out.stat().st_size} bytes)")
        return True
    cmd += ["--output", str(out), str(info["root"])]
    r = subprocess.run(cmd, cwd=RATTLE_ROOT, capture_output=True, text=True)
    if r.returncode:
        print(f"FAIL theorem {crate}:\n{r.stderr[-12000:]}", file=sys.stderr)
        return False
    print(f"OK   theorem {crate}: {out} ({out.stat().st_size} bytes)")
    return True


def main():
    if not RATTLE.is_file():
        sys.exit(f"missing {RATTLE}")
    STD_OUT.mkdir(parents=True, exist_ok=True)
    hashes = ROOT / ".build" / "logic.hashes"
    write_hashes(hashes)
    logic = logic_args()
    std_contracts = {}
    order = ["core", "os", "access", "global", "alloc", "heap", "std"]
    for c in order:
        txt = (RATTLE_ROOT / "library" / c / "BUILD.bazel").read_text()
        deps = list(dict.fromkeys(["core"] + re.findall(r'"//library/([^"]+)"', txt)))
        deps = [d for d in deps if d != c and d in std_contracts]
        out = STD_OUT / f"{c}.contracts"
        if not run_contracts(c, RATTLE_ROOT / "library" / c / "src" / "lib.rt",
                             std_antt(c), [std_contracts[d] for d in deps],
                             [(STD_OUT / f"{d}.rti", STD_OUT / f"{d}.rtc") for d in deps],
                             out, logic, hashes):
            return 1
        std_contracts[c] = out

    # Workspace crates in dependency order.
    crates = {}
    for b in sorted((ROOT / "crates").rglob("BUILD.bazel")):
        txt = b.read_text()
        m = re.search(r'rattle_(?:library|binary)\(\s*name\s*=\s*"([^"]+)"', txt)
        if not m:
            continue
        name = m.group(1)
        dm = re.search(r"\bdeps\s*=\s*\[([^\]]*)\]", txt, re.S)
        deps = [t.split(":")[-1] for _, t in re.findall(r'"//([^":]+):([^"]+)"', dm.group(1))] if dm else []
        root = b.parent / "src" / "lib.rt"
        specs = b.parent / "specs"
        proofs = b.parent / "proofs"
        crates[name] = {"deps": deps, "root": root, "specs": specs, "proofs": proofs}

    theorem_mode = "--theorem" in sys.argv or "--all" in sys.argv
    all_mode = "--all" in sys.argv
    jobs = 1
    argv = sys.argv[1:]
    if "--jobs" in argv:
        i = argv.index("--jobs")
        jobs = max(1, int(argv[i + 1]))
        del argv[i:i + 2]
    args = [a for a in argv if a not in ("--theorem", "--all", "--force")]
    wanted = set(crates) if all_mode else set(args)
    if wanted:
        closure = set()
        stack = [n for n in wanted if n in crates]
        while stack:
            n = stack.pop()
            if n in closure:
                continue
            closure.add(n)
            stack.extend(crates[n]["deps"])
        crates = {n: info for n, info in crates.items() if n in closure}

    ws_order = []
    seen = set()

    def visit(n):
        if n in seen or n not in crates:
            return
        seen.add(n)
        for d in crates[n]["deps"]:
            visit(d)
        ws_order.append(n)

    for n in crates:
        visit(n)

    # Group crates into dependency layers so crates in one layer can be
    # contracted in parallel without racing on each other's outputs.
    layers = {}
    for name in ws_order:
        ws_deps = [d for d in crates[name]["deps"] if d in crates]
        layers[name] = 0 if not ws_deps else 1 + max(layers[d] for d in ws_deps)
    by_layer = {}
    for name, level in layers.items():
        by_layer.setdefault(level, []).append(name)

    def prepare(name, ws_contracts):
        info = crates[name]
        antt = []
        if info["specs"].is_dir():
            for f in sorted(info["specs"].rglob("*.antt")):
                antt += ["--antt", f"{f.relative_to(info['specs'])}={f}"]
        if (info["proofs"] / "Impls.antt").is_file():
            antt += ["--antt", f"../proofs/Impls.antt={info['proofs'] / 'Impls.antt'}"]
        ws_deps = list(dict.fromkeys(d for d in info["deps"] if d in ws_contracts))
        deps = [std_contracts[lib] for lib in LIBS] + [ws_contracts[d] for d in ws_deps]
        interfaces = [(STD_OUT / f"{lib}.rti", STD_OUT / f"{lib}.rtc") for lib in LIBS]
        interfaces += [(WS_OUT / f"{d}.rti", WS_OUT / f"{d}.rtc") for d in ws_deps]
        return info, antt, deps, interfaces, WS_OUT / f"{name}.contracts"

    ws_contracts = {}
    passed, failed = [], []
    theorem_jobs = []
    from concurrent.futures import ThreadPoolExecutor
    with ThreadPoolExecutor(max_workers=jobs) as pool:
        for level in sorted(by_layer):
            work = [(name,) + prepare(name, ws_contracts) for name in by_layer[level]]
            if jobs > 1:
                results = list(pool.map(lambda w: run_contracts(w[0], w[1]["root"], w[2], w[3], w[4], w[5], logic, hashes), work))
            else:
                results = [run_contracts(w[0], w[1]["root"], w[2], w[3], w[4], w[5], logic, hashes) for w in work]
            for (name, info, antt, deps, interfaces, out), ok in zip(work, results):
                if not ok:
                    if not all_mode:
                        return 1
                    failed.append(name + " (contracts)")
                    continue
                ws_contracts[name] = out
                if theorem_mode and name in wanted:
                    theorem_jobs.append((name, info, deps, interfaces))

        if theorem_jobs and theorem_mode:
            def do_theorem(job):
                return job[0], run_theorem(job[0], job[1], job[2], job[3], logic, hashes)
            if jobs > 1:
                outcomes = list(pool.map(do_theorem, theorem_jobs))
            else:
                outcomes = [do_theorem(j) for j in theorem_jobs]
            for name, ok in outcomes:
                (passed if ok else failed).append(name)
                if not ok and not all_mode:
                    return 1
    if theorem_mode:
        print(f"THEOREM SUMMARY: {len(passed)} passed, {len(failed)} failed")
        if failed:
            print("FAILED: " + ", ".join(failed))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
