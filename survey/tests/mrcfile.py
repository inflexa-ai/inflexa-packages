import numpy as np, mrcfile
with mrcfile.new("a.mrc") as m: m.set_data(np.ones((4,4),"float32"))
with mrcfile.open("a.mrc") as m: assert m.data.sum()==16
print("OK")
