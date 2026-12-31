import numpy as np, pmdarima as pm
r=np.random.default_rng(1); y=np.cumsum(r.normal(.5,1,80)); assert len(pm.auto_arima(y,max_p=2,max_q=2).predict(5))==5
print("OK")
