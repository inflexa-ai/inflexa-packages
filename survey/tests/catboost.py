import numpy as np
from catboost import CatBoostClassifier
r=np.random.default_rng(0); x=r.normal(size=(300,4)); y=(x[:,0]>0).astype(int); m=CatBoostClassifier(iterations=30,verbose=0,allow_writing_files=False).fit(x,y); assert m.score(x,y)>.9
print("OK")
