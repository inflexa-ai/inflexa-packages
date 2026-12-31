import numpy as np; from ngboost import NGBRegressor
r=np.random.default_rng(1); x=r.normal(size=(200,2)); y=x[:,0]*3; m=NGBRegressor(n_estimators=60,verbose=False,random_state=1).fit(x,y); assert np.corrcoef(m.predict(x),y)[0,1]>.9
print("OK")
