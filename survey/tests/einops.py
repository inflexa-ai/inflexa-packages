import numpy as np; from einops import rearrange, reduce
x=np.arange(24).reshape(2,3,4); assert rearrange(x,"a b c -> b (a c)").shape==(3,8) and reduce(x,"a b c -> a","sum").tolist()==[66,210]
print("OK")
