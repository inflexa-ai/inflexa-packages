import numpy as np, hdbscan
r=np.random.default_rng(0); x=np.vstack([r.normal(c,.1,(50,2)) for c in(0,5,10)]); l=hdbscan.HDBSCAN(min_cluster_size=10).fit_predict(x); assert len(set(l)-{-1})==3; print("OK")
