import numpy as np, pymc as pm
with pm.Model():
    m=pm.Normal("m",0,10); pm.Normal("y",m,1,observed=np.random.default_rng(1).normal(3,1,50)); t=pm.sample(200,tune=200,chains=1,cores=1,random_seed=1,progressbar=False)
assert abs(float(t.posterior["m"].mean())-3)<.6
print("OK")
