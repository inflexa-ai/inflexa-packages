import numpy as np
from hmmlearn.hmm import GaussianHMM
r=np.random.default_rng(0); x=np.r_[r.normal(0,1,200),r.normal(10,1,200)][:,None]; m=GaussianHMM(2,random_state=0).fit(x); z=m.predict(x); assert len(set(z[:190]))==1 and z[0]!=z[-1]
print("OK")
