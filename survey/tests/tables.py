import tables as t, numpy as np
with t.open_file("a.h5","w") as f: f.create_carray("/","x",obj=np.arange(1000),filters=t.Filters(5,"blosc"))
with t.open_file("a.h5") as f: assert f.root.x[:].sum()==499500
print("OK")
