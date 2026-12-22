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
        n = min(loops, 256 * M // size); os.environ["LOOPS"] = str(n)
        for _ in range(max(1, loops // n)): f.seek(0); ext.bench_read(f, impl, size, False)
    
    ts = [threading.Thread(target=work) for _ in range(threads)]
    a = time.perf_counter(); [t.start() for t in ts]; [t.join() for t in ts]
    print((time.perf_counter() - a) * 1e3)
def main():
    sys.path.insert(0, str(ROOT / "pytests/python")); import _extension, shutil, sysconfig
    d = Path(tempfile.mkdtemp()); so = {}; names = ["14d395c", "ca0c27d", "once"]
    for name in names:
        for f in ("binary.rs", "lib.rs"): (ROOT / "src" / f).write_bytes((HERE / "v" / name / f).read_bytes()); os.utime(ROOT / "src" / f)
        (d / name).mkdir(); so[name] = str(d / name / ("pyo3_io_tests" + sysconfig.get_config_var("EXT_SUFFIX")))
        shutil.copy(_extension.artifact("release"), so[name])
    path = str(d / "data.bin")
    with open(path, "wb") as f:
        for _ in range(256): f.write(os.urandom(M))
    print(sys.version, sys.platform, os.cpu_count(), "cpus")
    impls = [(n, so[n], "read_exact") for n in names] + [("pyo3-file", so[names[0]], "legacy-exact")]
    for title, size, loops, threads, reopen in [
        ("alone, 65 KiB calls", 65 * K, 6000, 1, 0), ("alone, 128 KiB calls", 128 * K, 4000, 1, 0), ("alone, 256 KiB calls", 256 * K, 2000, 1, 0),
        ("alone, 1 MiB calls", M, 500, 1, 0), ("4 threads, 128 KiB calls", 128 * K, 1000, 4, 0)]:
        r = {n: [] for n, *_ in impls}
        for i in range(15):
            for n, lib, impl in impls[i % 4:] + impls[:i % 4]:
                r[n].append(float(subprocess.check_output([sys.executable, __file__, lib, impl, path, *map(str, (size, loops, threads, reopen))])))
        print(f"{title:30} " + " | ".join(f"{n} {st.median(x):7.1f} ({min(x):.0f}-{max(x):.0f}) ms" for n, x in r.items()), flush=True)
if __name__ == "__main__":
    a = sys.argv[1:]; child(*a[:3], *map(int, a[3:])) if a else main()
