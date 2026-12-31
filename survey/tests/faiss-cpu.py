import numpy as np, faiss
x=np.random.default_rng(0).random((1000,16),dtype="float32"); i=faiss.IndexFlatL2(16); i.add(x); d,n=i.search(x[:5],3); assert (n[:,0]==np.arange(5)).all()
print("OK")
