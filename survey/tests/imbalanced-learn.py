import numpy as np; from imblearn.over_sampling import SMOTE
r=np.random.default_rng(1); x=r.normal(size=(60,3)); y=np.r_[np.zeros(48),np.ones(12)]; a,b=SMOTE(random_state=1).fit_resample(x,y); assert (b==1).sum()==48
print("OK")
