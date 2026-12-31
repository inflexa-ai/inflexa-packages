import numpy as np, scrublet as s
r=np.random.default_rng(0); m=r.poisson(1,(300,400)); m[:150,:40]+=r.poisson(8,(150,40)); m[150:,40:80]+=r.poisson(8,(150,40)); d,_=s.Scrublet(m).scrub_doublets(verbose=False,n_prin_comps=10); assert d.shape==(300,)
print("OK")
