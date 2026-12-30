"""Collect the pinned Windows FFmpeg sources. Only --fetch accesses the network."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import csv
import hashlib
import io
from pathlib import Path
import re
import tarfile
import tomllib
from urllib.request import urlopen
import zipfile

here = Path(__file__).resolve().parent
cache = here.parent / "runtime/external"
manifest = here / "mediaSources.tsv"
archiveRoot = "external/"


def entries():
    with manifest.open(encoding="utf-8", newline="") as data:
        return list(csv.DictReader(data, delimiter="\t"))


def crateList():
    crates = {}
    for project in ("librsvg", "rav1e"):
        with tarfile.open(cache / (project + ".tar.gz")) as tree:
            lock = next(x for x in tree if x.name.count("/") == 1 and x.name.endswith("/Cargo.lock"))
            for pkg in tomllib.loads(tree.extractfile(lock).read().decode())["package"]:
                if "checksum" not in pkg:
                    continue
                name = f"{pkg['name']}-{pkg['version']}.crate"
                url = f"https://static.crates.io/crates/{pkg['name']}/{name}"
                if crates.setdefault(name, (pkg["checksum"], url))[0] != pkg["checksum"]:
                    raise ValueError(name)
    return crates


def checked(file, digest):
    with file.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != digest:
            raise ValueError(f"Wrong FFmpeg dependency SHA-256: {file.name}")


def sources():
    for row in entries():
        path = cache / row["file"]
        checked(path, row["sha256"])
        yield path
    for name, (digest, _) in sorted(crateList().items()):
        path = cache / "crates" / name
        checked(path, digest)
        yield path


def sourceTar(files):
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode="w", format=tarfile.PAX_FORMAT) as archive:
        for name, content in sorted(files):
            info = tarfile.TarInfo(name)
            info.size = len(content)
            info.mode = 0o755 if content.startswith(b"#!") else 0o644
            archive.addfile(info, io.BytesIO(content))
    return data.getvalue()


def download(url):
    with urlopen(url, timeout=180) as response:
        return response.read()


def special(name, url):
    # Export only the exact source paths used by the FFmpeg-Builds recipes.
    if name == "amf.tar":
        headers = (here / "amfHeaders.txt").read_text().splitlines()
        return sourceTar((file, download(url + file)) for file in headers)
    if name == "libmp3lame.tar":
        from urllib.parse import quote, unquote

        def walk(folder):
            listing = download(url + quote(folder))
            if b"Revision 7175" not in listing:
                raise ValueError("Unexpected LAME SVN revision")
            for href in re.findall(rb'href="([^"]+)"', listing):
                child = unquote(href.decode())
                if ".." in child or ":" in child or child.startswith("/") or "\\" in child:
                    continue
                path = folder + child
                if path.endswith("/"):
                    yield from walk(path)
                else:
                    yield path, download(url + quote(path))

        return sourceTar(walk(""))
    if name == "opencore-amr.tar":
        from dulwich.client import get_transport_and_path
        from dulwich.object_store import iter_tree_contents
        from dulwich.repo import MemoryRepo

        remote, revision = url.split("#")
        client, path = get_transport_and_path(remote)
        repo = MemoryRepo()
        client.fetch(path, repo, determine_wants=lambda *a, **kw: [revision.encode()])
        tree = repo[revision.encode()].tree
        return sourceTar((key.decode(), repo[sha].data)
                         for key, _, sha in iter_tree_contents(repo.object_store, tree))
    return download(url)


def populate(archive):
    def fetch(item):
        name, digest, url = item
        path = cache / name
        if path.exists():
            checked(path, digest)
            return
        data = archive.read(archiveRoot + name) if archive else special(name, url)
        if hashlib.sha256(data).hexdigest() != digest:
            raise ValueError(f"Unexpected source: {name}")
        path.write_bytes(data)

    (cache / "crates").mkdir(exist_ok=True, parents=True)
    with ThreadPoolExecutor(4) as pool:
        list(pool.map(fetch, ((r["file"], r["sha256"], r["source"]) for r in entries())))
        list(pool.map(fetch, (("crates/" + k, h, url) for k, (h, url) in crateList().items())))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--fetch", action="store_true")
    mode.add_argument("--restore", type=Path, metavar="FFmpeg-source.zip")
    args = parser.parse_args()
    if args.fetch:
        populate(None)
    else:
        with zipfile.ZipFile(args.restore) as archive:
            populate(archive)
