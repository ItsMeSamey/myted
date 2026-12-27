"""MyTed's compatibility CLI for the trusted shared selective stager."""
import argparse
import os
from pathlib import Path
import re
import runpy
import tarfile

# Local, reviewed bootstrap only; downloaded helper loading and byte
# verification remain in the single shared implementation.
bootstrap = runpy.run_path(str(Path(__file__).with_name("stage_ui_bootstrap.py")))
parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
parser.add_argument("--lock", type=Path, default=Path("ui.lock"))
parser.add_argument("--stage-lock", type=Path)
parser.add_argument("--selection", type=Path)
parser.add_argument("--archive", type=Path, default=os.getenv("SMALLTHINGZ_UI_ARCHIVE"))
parser.add_argument("--helper", type=Path, default=os.getenv("SMALLTHINGZ_UI_HELPER"))
parser.add_argument("--cache", type=Path,
                    default=os.getenv("SMALLTHINGZ_UI_CACHE", "build/smallthingz"))
metadata = parser.add_mutually_exclusive_group()
metadata.add_argument("--pin", action="store_true")
metadata.add_argument("--stage-pin", action="store_true")
args = parser.parse_args()
stage_lock = args.stage_lock or args.lock.with_name("ui.stage.lock")
selection = args.selection or args.lock.with_name("ui.sources.sha256")
try:
    if args.pin or args.stage_pin:
        if args.pin:
            path, bound = args.lock, 128
            pattern = rb"_ui_commit=([a-f0-9]{40})\n_ui_sha256=([a-f0-9]{64})\n"
        else:
            path, bound = stage_lock, 256
            pattern = rb"_ui_helper_sha256=([a-f0-9]{64})\n_ui_selection_sha256=([a-f0-9]{64})\n"
        match = re.fullmatch(pattern, bootstrap["read_regular"](path, bound, True))
        bootstrap["require"](match is not None, f"expected exact {path.name}")
        print(*(v.decode("ascii") for v in match.groups()))
    else:
        print(bootstrap["run"](args.lock, stage_lock, selection, args.cache,
                               "content-json-v1", archive=args.archive, helper=args.helper))
except (OSError, ValueError, EOFError, tarfile.TarError) as exc:
    parser.error(str(exc))
