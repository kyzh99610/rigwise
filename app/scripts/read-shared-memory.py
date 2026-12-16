"""Read RigWise's shared sensor memory (Settings -> Share with other programs) and print it.

Python 3.8+, standard library only, Windows. Usage:
    python read-shared-memory.py            print every reading once
    python read-shared-memory.py --json     print a JSON object instead
    python read-shared-memory.py --watch    print again every second (Ctrl+C stops)

Format: docs/shared-memory.md. This file is also a reference reader for other languages.
"""
import ctypes
import json
import struct
import sys
import time
from ctypes import wintypes

NAMES = ("Global\\RigWise_Sensors", "Local\\RigWise_Sensors")
MAGIC = 0x4D535752  # "RWSM"
FILE_MAP_READ = 0x0004
KINDS = {0: "other", 1: "temperature", 2: "voltage", 3: "fan", 4: "power", 5: "clock", 6: "usage", 7: "size", 8: "rate", 9: "time"}

k32 = ctypes.WinDLL("kernel32", use_last_error=True)
k32.OpenFileMappingW.restype = wintypes.HANDLE
k32.OpenFileMappingW.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.LPCWSTR]
k32.MapViewOfFile.restype = ctypes.c_void_p
k32.MapViewOfFile.argtypes = [wintypes.HANDLE, wintypes.DWORD, wintypes.DWORD, wintypes.DWORD, ctypes.c_size_t]
k32.UnmapViewOfFile.argtypes = [ctypes.c_void_p]
k32.CloseHandle.argtypes = [wintypes.HANDLE]


def open_view():
    """(handle, address, name) of the first section that exists."""
    for name in NAMES:
        h = k32.OpenFileMappingW(FILE_MAP_READ, False, name)
        if h:
            v = k32.MapViewOfFile(h, FILE_MAP_READ, 0, 0, 0)
            if v:
                return h, v, name
            k32.CloseHandle(h)
    raise SystemExit("RigWise isn't sharing sensor data (turn it on in RigWise: Settings -> Share with other programs).")


def text(b):
    return b.split(b"\0", 1)[0].decode("utf-8", "replace")


def read(v):
    """One consistent copy: retry while RigWise is writing (odd sequence) or wrote during the copy."""
    for _ in range(100):
        seq1 = struct.unpack("<Q", ctypes.string_at(v + 8, 8))[0]
        if seq1 % 2 == 0:
            hdr = ctypes.string_at(v, 64)
            magic, version, _, update_ms, hsize, rsize, count, cap, interval, flags, pid = struct.unpack_from("<IIQqIIIIIII", hdr)
            body = ctypes.string_at(v + hsize, rsize * min(count, cap)) if magic == MAGIC else b""
            seq2 = struct.unpack("<Q", ctypes.string_at(v + 8, 8))[0]
            if seq1 == seq2:
                break
        time.sleep(0.002)
    else:
        raise SystemExit("couldn't get a consistent copy")
    if magic != MAGIC:
        raise SystemExit("not RigWise data (wrong magic)")
    if version != 1:
        print(f"note: format version {version}, this reader knows version 1", file=sys.stderr)
    readings = []
    for i in range(min(count, cap)):
        r = body[i * rsize:(i + 1) * rsize]
        value, vmin, vmax, avg = struct.unpack_from("<dddd", r, 352)
        readings.append({
            "key": text(r[0:64]), "group": text(r[64:192]), "label": text(r[192:320]), "unit": text(r[320:352]),
            "value": value, "min": vmin, "max": vmax, "avg": avg, "kind": KINDS.get(struct.unpack_from("<I", r, 384)[0], "other"),
        })
    return {
        "updated": update_ms / 1000.0, "age_s": round(time.time() - update_ms / 1000.0, 1), "interval_ms": interval,
        "admin": bool(flags & 1), "low_level_sensors": bool(flags & 2), "pid": pid, "readings": readings,
    }


def show(d, name):
    print(f"{name}: {len(d['readings'])} readings, updated {d['age_s']} s ago, administrator={d['admin']}, low-level sensors={d['low_level_sensors']}")
    group = None
    for r in d["readings"]:
        if r["group"] != group:
            group = r["group"]
            print(f"[{group}]")
        print(f"  {r['label']:<40} {r['value']:>12.2f} {r['unit']:<6} min {r['min']:.2f}  max {r['max']:.2f}  avg {r['avg']:.2f}   ({r['key']})")


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    h, v, name = open_view()
    try:
        while True:
            d = read(v)
            if "--json" in sys.argv:
                print(json.dumps(d, ensure_ascii=False))
            else:
                show(d, name)
            if "--watch" not in sys.argv:
                break
            time.sleep(1)
            print()
    except KeyboardInterrupt:
        pass
    finally:
        k32.UnmapViewOfFile(v)
        k32.CloseHandle(h)


if __name__ == "__main__":
    main()
