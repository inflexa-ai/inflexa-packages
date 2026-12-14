"""Print `<gzip bytes> <plain bytes>`: the size sums of the layers of one image.

Usage: python3 -I images/layer-sizes.py <docker save archive>

A layer in the archive is a plain tar (classic image store) or a gzip blob
(containerd image store), and a zstd layer is an error. A plain layer is
compressed with zlib gzip at the default level, and a gzip layer is
decompressed to count its plain bytes. `docker push` compresses with Go
compress/gzip at the default level, which gives a near but not equal size. Thus
the gzip sum estimates the pushed size. The push job checks the exact size of
the pushed manifest.
"""

import gzip
import json
import sys
import tarfile
import zlib

CHUNK = 1 << 20
ZSTD_MAGIC = b"\x28\xb5\x2f\xfd"


def layer_sizes(stream):
    magic = stream.read(4)
    stream.seek(0)
    if magic == ZSTD_MAGIC:
        sys.exit("a zstd layer: the size of its gzip blob is unknown")
    is_gzip = magic[:2] == b"\x1f\x8b"
    compressed = 0
    plain = 0
    if is_gzip:
        while chunk := stream.read(CHUNK):
            compressed += len(chunk)
        stream.seek(0)
        with gzip.GzipFile(fileobj=stream) as unzipped:
            while chunk := unzipped.read(CHUNK):
                plain += len(chunk)
        return compressed, plain
    compressor = zlib.compressobj(zlib.Z_DEFAULT_COMPRESSION, zlib.DEFLATED, 31)
    while chunk := stream.read(CHUNK):
        plain += len(chunk)
        compressed += len(compressor.compress(chunk))
    compressed += len(compressor.flush())
    return compressed, plain


def main(path):
    with tarfile.open(path) as archive:
        manifest = json.load(archive.extractfile("manifest.json"))
        if len(manifest) != 1:
            sys.exit(f"expected one image in {path}, found {len(manifest)}")
        compressed = 0
        plain = 0
        for layer in manifest[0]["Layers"]:
            c, p = layer_sizes(archive.extractfile(layer))
            compressed += c
            plain += p
    print(compressed, plain)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(sys.argv[1])
