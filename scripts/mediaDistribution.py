"""Prepare the matching source download and notices without executing SDK binaries."""
import argparse
import hashlib
from pathlib import Path
import re
import tarfile
import zipfile
from tempfile import TemporaryDirectory

import mediaNotices

runtime = Path(__file__).resolve().parents[1] / "runtime"
source = "aa9f7a5289e6f597d472ac07999080a699975ce7"
recipes = "a205323295fe2ab7b3b7c459c73cd5b025fdce48"
version = "n8.1.4-49-gaa9f7a5289-20261226"
bundle = "FFmpeg-source.zip"
inputs = {
    "ffmpeg-20261226.tar.gz": "1a0e8576391ed5aa46b8071355d331c86e3b1236ba4dc462d6e443612c09ce9a",
    "recipes-20261226.tar.gz": "14fe0fd14362120e6d66b2189e5e6ff4fede579108b1ca29c83c6d21cf9d8a63",
}
files = {
    "avcodec-62.dll": "088b1c1e3ce0e1a46218fe5e081be37ebd3763227e0949e31ac832a21f8266ae",
    "avutil-60.dll": "be2014748b1893bb7f611c11d68c5985a320e9b5ced562609261b329f209546a",
    "swresample-6.dll": "38bc295579224a71774411ddac4358ad1f5d42db4bc14ca64ab6d5b5070de35f",
    "FFmpeg-LICENSE.txt": "da7eabb7bafdf7d3ae5e9f223aa5bdc1eece45ac569dc21b3b037520b4464768",
}


def checked(path, digest):
    data = path.read_bytes()
    if hashlib.sha256(data).hexdigest() != digest:
        raise ValueError(f"Unexpected SHA-256: {path.name}")
    return data


def dependencyIndex():
    rows = ["Upstream recipe inventory, including optional and disabled dependencies.",
            "Use FFmpeg-README.txt and the individual build scripts to check inclusion.",
            "Recipe\tRepository\tRevision"]
    with tarfile.open(runtime / "recipes-20261226.tar.gz") as tree:
        for entry in tree:
            name = entry.name.partition("/")[2]
            if not (entry.isfile() and name.startswith("scripts.d/") and name.endswith(".sh")):
                continue
            script = tree.extractfile(entry).read().decode()
            values = dict(re.findall(r"^SCRIPT_(REPO|COMMIT)=(.+)$", script, re.MULTILINE))
            if "REPO" in values:
                rows.append("\t".join([name, values["REPO"].strip('"'),
                                       values.get("COMMIT", "see recipe").strip('"')]))
    return ("\n".join(rows) + "\n").encode()


def prepare(directory, output, verify):
    for name, digest in files.items():
        data = checked(directory / name, digest)
        if name.endswith(".dll"):
            flags = re.search(rb"--prefix=/ffbuild[^\0]+", data).group().decode()
            if version.encode() not in data or any(arg in flags.split() for arg in
                                                   ("--enable-gpl", "--enable-nonfree")):
                raise ValueError(name)
    readme = f"""YukiRemote uses FFmpeg {version} under LGPL v3.
Copyright (c) 2000-2026 the FFmpeg developers. https://ffmpeg.org/
Download {bundle} alongside the Windows packages. It contains:
ffmpeg-20261226.tar.gz: https://github.com/FFmpeg/FFmpeg/tree/{source}
recipes-20261226.tar.gz: https://github.com/FFmpeg-Builds/FFmpeg-Builds/tree/{recipes}
external/: native archives, Rust crates and runtime license texts.
mediaSources.tsv and Rust.tsv list their provenance and SHA-256 digests.
See FFmpeg-THIRD-PARTY.txt for library notices. DEPENDENCIES.tsv lists all recipes,
including optional and disabled ones. The recipes contain the upstream patches.
SDK: https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/tag/autobuild-2026-12-26-12-40
YukiRemote ships the three shared DLLs unchanged. You may replace them with
compatible builds and debug those modifications. Close the app and host first.
For temporary assistance, use the portable distribution to replace libraries.

Build notes: unpack both archives. Follow the build repository README for Docker
and dependencies. Pin the FFmpeg checkout to {source}
instead of the moving release/8.1 branch. Variant: ./build.sh win64 lgpl-shared 8.1
Compiler: gcc 16.2.0 (crosstool-NG 1.29.0.36_fbb6372)
Configure flags recorded in the distributed binary:
{flags}
"""
    contents = {name: checked(runtime / name, digest) for name, digest in inputs.items()}
    with tarfile.open(runtime / "ffmpeg-20261226.tar.gz") as tree:
        gpl = tree.extractfile(f"FFmpeg-{source}/COPYING.GPLv3").read()
    external, licenses = mediaNotices.collect(directory)
    contents.update(external)
    notices = {
        "FFmpeg-THIRD-PARTY.txt": licenses,
        "FFmpeg-GPLv3.txt": gpl,
        "FFmpeg-README.txt": readme.encode(),
        "FFmpeg-SHA256.txt": "".join(f"{digest}  {name}\n" for name, digest in files.items()).encode(),
    }
    contents["DEPENDENCIES.tsv"] = dependencyIndex()
    contents.update(notices)
    contents["FFmpeg-LICENSE.txt"] = (directory / "FFmpeg-LICENSE.txt").read_bytes()
    if verify:
        for name, data in notices.items():
            if (directory / name).read_bytes() != data:
                raise ValueError(name)
        with zipfile.ZipFile(output / bundle) as archive:
            if sorted(archive.namelist()) != sorted(contents):
                raise ValueError(bundle)
            for name, data in contents.items():
                if isinstance(data, Path):
                    with archive.open(name) as stream:
                        digest = hashlib.file_digest(stream, "sha256").digest()
                    with data.open("rb") as stream:
                        if hashlib.file_digest(stream, "sha256").digest() != digest:
                            raise ValueError(name)
                elif archive.read(name) != data:
                    raise ValueError(name)
    else:
        for name, data in notices.items():
            (directory / name).write_bytes(data)
        output.mkdir(parents=True, exist_ok=True)
        with TemporaryDirectory(dir=output) as tmp:
            staged = Path(tmp) / bundle
            with zipfile.ZipFile(staged, "w") as archive:
                for name, data in contents.items():
                    archive.writestr(zipfile.ZipInfo(name), data.read_bytes() if isinstance(data, Path) else data)
            staged.replace(output / bundle)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("directory", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--verify", action="store_true")
    args = parser.parse_args()
    prepare(args.directory, args.output, args.verify)
