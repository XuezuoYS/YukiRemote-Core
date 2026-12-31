"""Match the pinned FFmpeg DLLs to evidence and reproduce upstream notices."""
from collections import defaultdict
import re
import tarfile
import mediaSources as sources

licenseName = re.compile(r"^(?:licen[cs]e|copying|notice|copyright|patents)(?:[._ -].*)?$", re.I)
extra = {
    "freetype": ("docs/FTL.TXT",),
    "libiconv": ("libcharset/COPYING.LIB",),
    "vvenc": ("thirdparty/VTM_license.txt", "thirdparty/nlohmann_json/LICENSE.MIT", "thirdparty/simde/COPYING"),
    "lcevcdec": ("licenses/fmt/LICENSE", "licenses/nlohmann_json/LICENSE.MIT", "licenses/vma/LICENSE.txt"),
    "pthread-win32": ("docs/COPYING.md", "docs/LICENSE.md", "docs/NOTICE.md"),
    "kvazaar": ("src/threadwrapper/LICENSE",),
    "libjxl": ("lib/extras/LICENSE.apngdis",),
    "gnulib": ("doc/COPYING.LESSERv2", "doc/COPYING.LESSERv3"),
}


def licenseTexts(file):
    project = file.name.split(".")[0]
    if file.suffix == ".txt":
        yield file.name, file.read_bytes()
        return
    with tarfile.open(file) as tree:
        for item in tree:
            if not item.isfile():
                continue
            name = item.name if file.suffix == ".tar" else item.name.partition("/")[2]
            if project == "ffnvcodec" and name.endswith(".h"):
                yield name, tree.extractfile(item).read().split(b"*/", 1)[0] + b"*/"
            elif project == "amf" and name.endswith(".h"):
                data = tree.extractfile(item).read()
                yield name, b"\n".join(line for line in data.splitlines()[:40] if line.startswith(b"//"))
            elif (licenseName.fullmatch(name) and "/" not in name and name != "license_template.txt"
                  or name in extra.get(project, ())
                  or name.startswith(("COPYING.MinGW-w64", "LICENSES/"))
                  or name.startswith("third_party/") and licenseName.fullmatch(name.split("/")[-1])):
                yield name, tree.extractfile(item).read()


def evidence(binaries):
    # All DLLs contain the same configure string, even for unused features.
    for label, data in binaries.items():
        binaries[label] = re.sub(rb"--prefix=/ffbuild[^\0]+", b"", data).lower()
    for row in sources.entries():
        for pair in row["evidence"].split(";"):
            target, marker = pair.split(":", 1)
            if target in ("headers", "recipe"):
                continue
            if marker.lower().encode() not in binaries[target]:
                raise ValueError(f"{row['file']}: missing {pair}")
    names = re.findall(rb"/(?:vendor|index.crates.io-[\da-f]+)/([a-z0-9_.+-]+-\d+\.\d+\.\d+)/",
                       binaries["codec"])
    return {name.decode() + ".crate" for name in names}


def collect(directory, sourceUrl):
    detected = evidence({
        "codec": (directory / "avcodec-62.dll").read_bytes(),
        "util": (directory / "avutil-60.dll").read_bytes(),
        "swr": (directory / "swresample-6.dll").read_bytes(),
    })
    files = {}
    groups = defaultdict(list)
    crates = ["Archive\tEvidence\tSHA-256\tSource"]
    locked = sources.crateList()
    if not detected or not detected.issubset(locked):
        raise ValueError(f"Review FFmpeg Rust dependencies: {detected - locked}")
    for path in sources.sources():
        files[sources.archiveRoot + path.relative_to(sources.cache).as_posix()] = path
        if path.suffix == ".crate":
            digest, url = locked[path.name]
            status = "avcodec path" if path.name in detected else "lockfile only"
            crates.append(f"{path.name}\t{status}\t{digest}\t{url}")
            if path.name not in detected:
                continue
            if path.name == "selectors-0.40.0.crate":
                # This crate declares MPL-2.0 and omits the license text.
                path = sources.cache / "MPL-2.0.txt"
        found = False
        for name, raw in licenseTexts(path):
            if not raw.strip():
                continue
            try:
                text = raw.decode("utf-8-sig")
            except UnicodeDecodeError:
                text = raw.decode("latin1")
            groups[text.strip()].append(f"{path.name} / {name}")
            found = True
        if not found:
            raise ValueError(f"No notice found: {path.name}")

    parts = [
        "FFmpeg external components | YukiRemote Windows",
        "This FFmpeg build uses LAME (https://lame.sourceforge.io/).",
        "Portions of this software are copyright (c) 1996-2026 The FreeType Project "
        "(https://freetype.org). All rights reserved.",
        f"Sources, FFmpeg-Builds scripts and patches: {sourceUrl}",
        "mediaSources.tsv lists native sources and evidence. codec, util and swr refer to "
        "avcodec, avutil and swresample. headers and recipe indicate build inputs only.",
        "Rust.tsv distinguishes source paths in avcodec from additional locked sources. "
        "selectors 0.40.0 uses MPL-2.0. Each source archive retains its original notices.",
    ]
    for text, labels in groups.items():
        parts.extend(("\n".join(labels), text))
    files["mediaSources.tsv"] = sources.manifest.read_text().replace("\r\n", "\n").encode()
    files["Rust.tsv"] = ("\n".join(crates) + "\n").encode()
    return files, ("\n".join(line.rstrip() for line in "\n\n".join(parts).splitlines()) + "\n").encode()
