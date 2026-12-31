import numpy as np, pandas as pd; from linearmodels.panel import PanelOLS
r=np.random.default_rng(1); i=pd.MultiIndex.from_product([range(20),range(10)]); x=pd.DataFrame({"x":r.normal(size=200)},index=i); y=2*x["x"]+r.normal(size=200)*.1; assert abs(PanelOLS(y,x,entity_effects=True).fit().params["x"]-2)<.05
print("OK")
