"""Launch foliokey from Python without invoking a standalone .exe."""

import ctypes
import os
import sys
from pathlib import Path


def main() -> int:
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

    pdf_arg = sys.argv[1].encode("utf-8") if len(sys.argv) > 1 else None
    return int(lib.foliokey_run(pdf_arg))


if __name__ == "__main__":
    raise SystemExit(main())
