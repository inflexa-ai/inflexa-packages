import numpy as np; from hyperopt import fmin, tpe, hp
b=fmin(lambda x:(x-2)**2,hp.uniform("x",-5,5),algo=tpe.suggest,max_evals=60,rstate=np.random.default_rng(1),show_progressbar=False); assert abs(b["x"]-2)<.7
print("OK")
