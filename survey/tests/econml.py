import numpy as np; from econml.dml import LinearDML
r=np.random.default_rng(1); x=r.normal(size=(500,1)); t=x[:,0]+r.normal(size=500); y=2*t+x[:,0]+r.normal(size=500)*.1; m=LinearDML(random_state=1); m.fit(y,t,X=x); assert abs(m.effect(x).mean()-2)<.2
print("OK")
