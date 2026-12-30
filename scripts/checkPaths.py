"""Check binaries and unpacked archive members without running the application."""
from pathlib import Path
import sys
import tarfile
import zipfile


def pathMarkers():
    core = Path(__file__).resolve().parents[1]
    paths = {str(Path.home()), str(core), str(Path.cwd().resolve()),
             "\\Users\\", "/Users/", "/.cargo/registry/", "/.rustup/toolchains/"}
    # Match checkout roots, leaving documented relative paths like ../YukiRemote-Core/ intact.
    paths.update(str(core.parent / f"YukiRemote-{name}") for name in ("Core", "Client", "Server"))
    return {variant.encode(codec)
            for path in paths if len(path) > 3
            for variant in (path.replace("\\", "/"), path.replace("/", "\\"))
            for codec in ("utf-8", "utf-16le")}


markers = pathMarkers()


def checkStream(stream, name):
    overlap = max(map(len, markers)) - 1
    tail = b""
    while chunk := stream.read(1024 * 1024):
        data = tail + chunk
        if any(marker in data for marker in markers):
            raise ValueError(f"Local build path in {name}")
        tail = data[-overlap:]


def checkFile(path):
    if path.suffix in (".zip", ".apk"):
        with zipfile.ZipFile(path) as archive:
            for entry in archive.infolist():
                with archive.open(entry) as stream:
                    checkStream(stream, f"{path.name}/{entry.filename}")
    elif path.name.endswith(".tar.gz"):
        with tarfile.open(path, "r|gz") as archive:
            for entry in archive:
                if entry.isfile():
                    with archive.extractfile(entry) as stream:
                        checkStream(stream, f"{path.name}/{entry.name}")
    else:
        with path.open("rb") as stream:
            checkStream(stream, path)


if __name__ == "__main__":
    for arg in sys.argv[1:]:
        path = Path(arg)
        for file in path.rglob("*") if path.is_dir() else [path]:
            if file.is_file():
                checkFile(file)
            elif not file.is_dir():
                sys.exit(f"Missing file: {file}")
