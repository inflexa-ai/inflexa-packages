import hnswlib, numpy as np
x=np.random.default_rng(0).random((500,8),dtype="float32"); i=hnswlib.Index("l2",8); i.init_index(500); i.add_items(x); l,_=i.knn_query(x,1); assert (l[:,0]==np.arange(500)).mean()>.95
print("OK")
