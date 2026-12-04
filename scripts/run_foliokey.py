"""Launch foliokey from Python without invoking a standalone .exe."""

import ctypes
import os
import subprocess
import sys
from pathlib import Path


def _run_worker(pdf_arg: bytes | None) -> int:
    here = Path(__file__).resolve().parent
    if sys.platform == "win32":
        lib_name = "foliokey.dll"
        if hasattr(os, "add_dll_directory"):
            os.add_dll_directory(str(here))
    elif sys.platform == "darwin":
        lib_name = "libfoliokey.dylib"
    else:
        lib_name = "libfoliokey.so"

    lib_path = here / lib_name
    if not lib_path.exists():
        print(f"Error: could not find {lib_path}", file=sys.stderr)
        return 1

    lib = ctypes.CDLL(str(lib_path))
    lib.foliokey_run.argtypes = [ctypes.c_char_p]
    lib.foliokey_run.restype = ctypes.c_int
    return int(lib.foliokey_run(pdf_arg))


def _spawn_detached_windows(args: list[str]) -> int:
    exe = Path(sys.executable)
    pythonw = exe.with_name("pythonw.exe")
    runner = str(pythonw if pythonw.exists() else exe)
    flags = (
        subprocess.DETACHED_PROCESS
        | subprocess.CREATE_NEW_PROCESS_GROUP
        | subprocess.CREATE_NO_WINDOW
    )
    subprocess.Popen(
        [runner, str(Path(__file__).resolve()), "--worker", *args],
        creationflags=flags,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        close_fds=True,
    )
    return 0


def main() -> int:
    args = sys.argv[1:]
    if sys.platform == "win32" and "--worker" not in args:
        return _spawn_detached_windows(args)

    filtered = [a for a in args if a != "--worker"]
    pdf_arg = filtered[0].encode("utf-8") if filtered else None
    return _run_worker(pdf_arg)


if __name__ == "__main__":
    raise SystemExit(main())
