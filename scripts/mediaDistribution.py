"""Prepare the matching source download and notices without executing SDK binaries."""
import argparse
import hashlib
from pathlib import Path
import re
import tarfile
import zipfile
from tempfile import TemporaryDirectory

runtime = Path(__file__).resolve().parents[1] / "runtime"
source = "aa9f7a5289e6f597d472ac07999080a699975ce7"
recipes = "a205323295fe2ab7b3b7c459c73cd5b025fdce48"
version = "n8.1.4-49-gaa9f7a5289-20261226"
bundle = "FFmpeg-source.zip"
tag = f"dependency-ffmpeg-{version}"
sourceUrl = f"https://github.com/XuezuoYS/YukiRemote-Core/releases/download/{tag}/{bundle}"
output = runtime.parent / "dist/dependencies" / tag
licenseDir = runtime.parent / "licenses/ffmpeg"
# Reviewed copies let Client package the runtime without the source cache.
licenseHashes = {
    "FFmpeg-GPLv3.txt": "8ceb4b9ee5adedde47b31e975c1d90c73ad27b6b165a1dcd80c7c545eb65b903",
    "FFmpeg-THIRD-PARTY.txt": "b2c630cdc60875b7dccba6e623b9b3471123a5f96c65c3d28decadbf2f204e8c",
}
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


def runtimeNotices(directory):
    for name, digest in files.items():
        data = checked(directory / name, digest)
        if name.endswith(".dll"):
            flags = re.search(rb"--prefix=/ffbuild[^\0]+", data).group().decode()
            if version.encode() not in data or any(arg in flags.split() for arg in
                                                   ("--enable-gpl", "--enable-nonfree")):
                raise ValueError(name)
    readme = f"""YukiRemote uses FFmpeg {version} under LGPL v3.
Copyright (c) 2000-2026 the FFmpeg developers. https://ffmpeg.org/
Corresponding source, build scripts and patches:
{sourceUrl}
The archive contains:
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
    return {
        **{name: checked(licenseDir / name, digest) for name, digest in licenseHashes.items()},
        "FFmpeg-README.txt": readme.encode(),
        "FFmpeg-SHA256.txt": "".join(f"{digest}  {name}\n" for name, digest in files.items()).encode(),
    }


def sourceContents(directory, notices):
    import mediaNotices

    contents = {name: checked(runtime / name, digest) for name, digest in inputs.items()}
    with tarfile.open(runtime / "ffmpeg-20261226.tar.gz") as tree:
        gpl = tree.extractfile(f"FFmpeg-{source}/COPYING.GPLv3").read()
    external, licenses = mediaNotices.collect(directory, sourceUrl)
    for name, data in [("FFmpeg-GPLv3.txt", gpl), ("FFmpeg-THIRD-PARTY.txt", licenses)]:
        if notices[name] != data:
            raise ValueError(f"Review and update {licenseDir / name} before publishing")
    contents.update(external)
    contents["DEPENDENCIES.tsv"] = dependencyIndex()
    contents.update(notices)
    contents["FFmpeg-LICENSE.txt"] = (directory / "FFmpeg-LICENSE.txt").read_bytes()
    return contents


def checksum(path):
    with path.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    return f"{digest}  {bundle}\n".encode()


def verifyArchive(path, contents):
    with zipfile.ZipFile(path) as archive:
        if sorted(archive.namelist()) != sorted(contents):
            raise ValueError(bundle)
        for name, data in contents.items():
            if isinstance(data, Path):
                with archive.open(name) as stream, data.open("rb") as original:
                    if hashlib.file_digest(stream, "sha256").digest() != hashlib.file_digest(original, "sha256").digest():
                        raise ValueError(name)
            elif archive.read(name) != data:
                raise ValueError(name)


def prepare(directory, sources, verify):
    notices = runtimeNotices(directory)
    for name, data in notices.items():
        if verify:
            if (directory / name).read_bytes() != data:
                raise ValueError(name)
        else:
            (directory / name).write_bytes(data)
    if not sources:
        return

    contents = sourceContents(directory, notices)
    if verify:
        verifyArchive(output / bundle, contents)
        if (output / "SHA256SUMS").read_bytes() != checksum(output / bundle):
            raise ValueError("SHA256SUMS")
    else:
        output.mkdir(parents=True, exist_ok=True)
        with TemporaryDirectory(dir=output) as tmp:
            staged = Path(tmp) / bundle
            with zipfile.ZipFile(staged, "w") as archive:
                for name, data in contents.items():
                    archive.writestr(zipfile.ZipInfo(name), data.read_bytes() if isinstance(data, Path) else data)
            verifyArchive(staged, contents)
            (Path(tmp) / "SHA256SUMS").write_bytes(checksum(staged))
            staged.replace(output / bundle)
            (Path(tmp) / "SHA256SUMS").replace(output / "SHA256SUMS")
    print(output)
    print(sourceUrl)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("directory", type=Path)
    parser.add_argument("--sources", action="store_true", help="Build or verify the Core source release")
    parser.add_argument("--verify", action="store_true")
    args = parser.parse_args()
    prepare(args.directory, args.sources, args.verify)
