#!/usr/bin/env python3
"""The warm workload of matplotlib.

The first import of pyplot makes the font list. The list must have the fonts of
the catalog, which matplotlib finds with `fc-list` of the PATH. The render proves
the Agg path that each analysis writes its figures through. The bytes go to a
buffer in memory, because a workload writes no file.
"""

import io
import logging
import sys

import matplotlib

# scripts/base-catalog/warm-cache.py reads the message that names the loaded font list.
logging.basicConfig()
logging.getLogger("matplotlib.font_manager").setLevel(logging.DEBUG)

# A container has no display, thus an analysis renders through Agg. Name the
# backend before the first import of pyplot.
matplotlib.use("Agg")

import matplotlib.pyplot as plt  # noqa: E402
import numpy as np  # noqa: E402
import pandas as pd  # noqa: E402
import seaborn as sns  # noqa: E402
from matplotlib.font_manager import fontManager  # noqa: E402


def main() -> None:
    fonts = f"{sys.prefix}/fonts/"
    if not any(font.fname.startswith(fonts) for font in fontManager.ttflist):
        sys.exit(f"the font list has no font of {fonts}")
    rng = np.random.default_rng(0)
    frame = pd.DataFrame(rng.normal(size=(20, 10)), columns=[f"g{i}" for i in range(10)])
    # `sns.heatmap` is the seaborn entry point of this product: the skill
    # references draw their matrices with it.
    fig, ax = plt.subplots(figsize=(4, 3))
    sns.heatmap(frame, cmap="RdBu_r", center=0, ax=ax)
    ax.set_title("marker expression")
    buffer = io.BytesIO()
    fig.savefig(buffer, format="png", dpi=100, bbox_inches="tight")
    plt.close(fig)
    print(f"[warm] matplotlib: figure of {len(buffer.getvalue())} bytes")


if __name__ == "__main__":
    main()
