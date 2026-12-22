"""Temporary: read_exact in 64 KiB pieces against 256 KiB, one fresh process per measurement."""
import json, os, re, statistics as st, subprocess, sys, tempfile, threading, time
from pathlib import Path
HERE = Path(__file__).resolve().parent; ROOT = HERE.parent; K = 1024; M = K * K
def child(so, impl, path, size, loops, threads, reopen):
    import importlib.machinery, importlib.util
    l = importlib.machinery.ExtensionFileLoader("pyo3_io_tests", so)
    ext = importlib.util.module_from_spec(importlib.util.spec_from_loader("pyo3_io_tests", l)); l.exec_module(ext)
    def work():
        f = open(path, "rb")
        for i in range(loops):
            if reopen: f.close(); f = open(path, "rb")
            elif f.tell() + size > 256 * M: f.seek(0)
            ext.bench_read(f, impl, size, False)
    work_once = open(path, "rb"); ext.bench_read(work_once, impl, size, False)
    ts = [threading.Thread(target=work) for _ in range(threads)]
    a = time.perf_counter(); [t.start() for t in ts]; [t.join() for t in ts]
    print((time.perf_counter() - a) * 1e3)
def main():
    sys.path.insert(0, str(ROOT / "pytests/python")); import _extension, shutil, sysconfig
    src = ROOT / "src/binary.rs"; text = src.read_text(encoding="utf-8"); d = Path(tempfile.mkdtemp()); so = {}
    for name, piece in (("64K", 64), ("256K", 256)):
        src.write_text(re.sub(r"LOCAL_PIECE: usize = \d+ \*", f"LOCAL_PIECE: usize = {piece} *", text), encoding="utf-8", newline="\n")
        (d / name).mkdir(); so[name] = str(d / name / ("pyo3_io_tests" + sysconfig.get_config_var("EXT_SUFFIX")))
        shutil.copy(_extension.artifact("release"), so[name])
    src.write_text(text, encoding="utf-8", newline="\n"); path = str(d / "data.bin")
    with open(path, "wb") as f:
        for _ in range(256): f.write(os.urandom(M))
    print(sys.version, sys.platform, os.cpu_count(), "cpus")
    impls = [("64K", so["64K"], "read_exact"), ("256K", so["256K"], "read_exact"), ("pyo3-file", so["64K"], "legacy-exact")]
    for title, size, loops, threads, reopen in [
        ("alone, 256 KiB calls", 256 * K, 1000, 1, 0), ("alone, 1 MiB calls", M, 250, 1, 0), ("alone, 4 MiB calls", 4 * M, 60, 1, 0),
        ("alone, 256 MiB", 256 * M, 1, 1, 0), ("alone, 200 files, 1 MiB each", M, 200, 1, 1),
        ("4 threads, 256 KiB calls", 256 * K, 250, 4, 0), ("4 threads, 1 MiB calls", M, 60, 4, 0), ("4 threads, 4 MiB calls", 4 * M, 16, 4, 0)]:
        r = {n: [] for n, *_ in impls}
        for i in range(9):
            for n, lib, impl in impls[i % 3:] + impls[:i % 3]:
                r[n].append(float(subprocess.check_output([sys.executable, __file__, lib, impl, path, *map(str, (size, loops, threads, reopen))])))
        print(f"{title:30} " + " | ".join(f"{n} {st.median(x):7.1f} ({min(x):.0f}-{max(x):.0f}) ms" for n, x in r.items()), flush=True)
if __name__ == "__main__":
    a = sys.argv[1:]; child(*a[:3], *map(int, a[3:])) if a else main()
