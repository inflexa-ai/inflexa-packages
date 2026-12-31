import pandas as pd; from mlxtend.frequent_patterns import apriori
d=pd.DataFrame({"a":[1,1,1,0],"b":[1,1,0,0],"c":[0,0,0,1]}).astype(bool); assert len(apriori(d,min_support=.5,use_colnames=True))==3
print("OK")
