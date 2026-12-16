# RigWise shared sensor memory

RigWise can publish its live sensor readings for other programs: desktop widgets, Stream Deck
plugins, overlays or your own scripts. Turn it on in **Settings → Share with other programs**
(off by default). While it is on and RigWise is running, every reading of the live monitor is
written into a named shared memory section once a second.

A reference reader in Python (standard library only) is in
[`app/scripts/read-shared-memory.py`](../app/scripts/read-shared-memory.py).

## Name and access

| RigWise runs | Section name | Who can read |
|---|---|---|
| as administrator (the installed version) | `Global\RigWise_Sensors` | every signed-in user's programs, medium integrity and up |
| without administrator rights | `Local\RigWise_Sensors` | programs in the same Windows session |

Open it with `OpenFileMappingW(FILE_MAP_READ, FALSE, name)` and `MapViewOfFile(h, FILE_MAP_READ, 0, 0, 0)`;
try the Global name first. Readers get read access only: the section's security descriptor gives
write access to SYSTEM and Administrators (elevated) alone, and its medium mandatory label keeps
sandboxed low-integrity processes out.

CPU temperatures, CPU power, VID, fan speeds and DIMM temperatures need RigWise to run as
administrator with the PawnIO driver installed (flag 2 below). The per-core measured clock
("实测频率") is only included while RigWise's live monitor page is open, because measuring it keeps
every core busy for a few milliseconds.

## Layout (version 1)

All numbers are little-endian. Strings are UTF-8, NUL-terminated, padded with zeros.

### Header (64 bytes, offset 0)

| Offset | Type | Field |
|---|---|---|
| 0 | u32 | magic `0x4D535752` (the bytes `RWSM`) |
| 4 | u32 | format version, `1` |
| 8 | u64 | sequence number: odd while RigWise is writing, even when the data is consistent |
| 16 | i64 | time of the last update, Unix milliseconds (UTC) |
| 24 | u32 | header size (64): records start here |
| 28 | u32 | record size (512) |
| 32 | u32 | number of records in this update (0 after RigWise stopped sharing) |
| 36 | u32 | record capacity (256) |
| 40 | u32 | update interval in milliseconds (1000) |
| 44 | u32 | flags: `1` = RigWise runs as administrator, `2` = low-level sensors (PawnIO) active |
| 48 | u32 | process ID of RigWise |
| 52 | 12 bytes | reserved, zero |

Use the header and record sizes from the header rather than constants, so later versions can grow
both without breaking readers.

### Record (512 bytes each, starting at offset `header size`)

| Offset | Type | Field |
|---|---|---|
| 0 | char[64] | key: stable ASCII identifier, e.g. `cpu_temp`, `cpu_pwr`, `cpu_vid`, `gpu0_temp`, `disk0_temp`, `fan_CPUFAN` |
| 64 | char[128] | group, in RigWise's display language, e.g. `处理器` / `Processor` |
| 192 | char[128] | label, in RigWise's display language |
| 320 | char[32] | unit: `°C`, `V`, `RPM`, `W`, `MHz`, `%`, `GB`, `MB/s`, `/s`, `ms` or empty |
| 352 | f64 | current value |
| 360 | f64 | minimum since RigWise started sampling (or the user reset the statistics) |
| 368 | f64 | maximum, same period |
| 376 | f64 | average, same period |
| 384 | u32 | kind: 0 other, 1 temperature, 2 voltage, 3 fan, 4 power, 5 clock, 6 usage, 7 size, 8 rate, 9 time |
| 388 | 124 bytes | reserved, zero |

Match readings by **key**, not by label (labels change with the display language). Keys that name a
device (disks, network adapters, GPU engines) contain an index or the device name; list the records
once to see what your PC has (`python app/scripts/read-shared-memory.py` prints every key).
`cpu_lim` and `gpu0_lim` hold the number of active limit reasons (0 = not limited); the reasons
themselves are only shown in RigWise.

## Reading a consistent copy

RigWise updates the section in place. To get a copy that isn't half old, half new:

1. Read the sequence number (offset 8). If it is odd, wait a millisecond and start again.
2. Copy the header and `count × record size` bytes of records.
3. Read the sequence number again. If it changed, start again.

Check the update time too: if it is more than a few seconds old, RigWise has stopped (a reader that
keeps its handle open keeps the section alive after RigWise exits; RigWise then sets the record
count to 0).

## Python example

```python
import ctypes, struct
from ctypes import wintypes
k32 = ctypes.WinDLL("kernel32", use_last_error=True)
k32.OpenFileMappingW.restype = wintypes.HANDLE
k32.OpenFileMappingW.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.LPCWSTR]
k32.MapViewOfFile.restype = ctypes.c_void_p
k32.MapViewOfFile.argtypes = [wintypes.HANDLE, wintypes.DWORD, wintypes.DWORD, wintypes.DWORD, ctypes.c_size_t]

h = k32.OpenFileMappingW(4, False, "Global\\RigWise_Sensors") or k32.OpenFileMappingW(4, False, "Local\\RigWise_Sensors")
v = k32.MapViewOfFile(h, 4, 0, 0, 0)
while True:
    seq = struct.unpack("<Q", ctypes.string_at(v + 8, 8))[0]
    hdr = ctypes.string_at(v, 64)
    count, rsize, hsize = struct.unpack_from("<I", hdr, 32)[0], struct.unpack_from("<I", hdr, 28)[0], struct.unpack_from("<I", hdr, 24)[0]
    body = ctypes.string_at(v + hsize, count * rsize)
    if seq % 2 == 0 and seq == struct.unpack("<Q", ctypes.string_at(v + 8, 8))[0]:
        break
for i in range(count):
    r = body[i * rsize:(i + 1) * rsize]
    key = r[0:64].split(b"\0")[0].decode()
    unit = r[320:352].split(b"\0")[0].decode()
    value = struct.unpack_from("<d", r, 352)[0]
    print(key, value, unit)
```

## C layout

```c
#pragma pack(push, 1)
typedef struct {
    uint32_t magic, version;
    volatile uint64_t sequence;
    int64_t  update_unix_ms;
    uint32_t header_size, record_size, record_count, record_capacity, interval_ms, flags, pid;
    uint8_t  reserved[12];
} RigWiseSensorsHeader;          /* 64 bytes */

typedef struct {
    char     key[64];
    char     group[128];
    char     label[128];
    char     unit[32];
    double   value, min, max, avg;
    uint32_t kind;
    uint8_t  reserved[124];
} RigWiseSensorsRecord;          /* 512 bytes */
#pragma pack(pop)
```
