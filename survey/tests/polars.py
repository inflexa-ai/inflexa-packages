import polars as pl, numpy as np
d=pl.DataFrame({"g":["a","b"]*3,"x":np.arange(6.)}); o=d.lazy().group_by("g").agg(pl.col("x").sum()).sort("g").collect(); assert o["x"].to_list()==[6.,9.]; print("OK",pl.__version__)
