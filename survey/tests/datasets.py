from datasets import Dataset
d=Dataset.from_dict({"g":["a","b","c"],"x":[1,2,3]}).filter(lambda r: r["x"]>1).map(lambda r: {"y":r["x"]*2}); assert d["y"][:]==[4,6]
print("OK")
