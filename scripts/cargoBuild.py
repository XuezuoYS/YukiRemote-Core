"""Run Cargo with portable source paths for YukiRemote distribution builds."""
import os
from pathlib import Path
import subprocess
import sys


def buildEnvironment():
    env = os.environ.copy()
    flags = env.get("CARGO_ENCODED_RUSTFLAGS")
    args = flags.split("\x1f") if flags else env.get("RUSTFLAGS", "").split()
    core = Path(__file__).resolve().parents[1]
    roots = {
        Path.home(): "/home/build",
        Path(env.get("CARGO_HOME", Path.home() / ".cargo")).resolve(): "/cargo",
        Path(env.get("RUSTUP_HOME", Path.home() / ".rustup")).resolve(): "/rust",
        core: "/src/core",
        Path.cwd().resolve(): "/src/project",
    }
    # rustc uses the last matching prefix. Prefer the most specific one.
    for path in sorted(roots, key=lambda p: len(p.parts)):
        if path.parent == path:
            continue
        for prefix in dict.fromkeys((str(path), path.as_posix())):
            args.append(f"--remap-path-prefix={prefix}={roots[path]}")
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(args)
    return env


if __name__ == "__main__":
    sys.exit(subprocess.call(["cargo", *sys.argv[1:]], env=buildEnvironment()))
