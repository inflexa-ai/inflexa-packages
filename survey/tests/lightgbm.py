import numpy as np, lightgbm as lgb
r=np.random.default_rng(0); x=r.normal(size=(500,5)); y=(x[:,0]>0).astype(int); m=lgb.LGBMClassifier(n_estimators=20,verbose=-1).fit(x,y); assert m.score(x,y)>.95
print("OK")
