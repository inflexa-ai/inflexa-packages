import duckdb,pandas as pd
d=pd.DataFrame({"a":[1,2,3]}); assert duckdb.sql("select sum(a) from d").fetchall()[0][0]==6
print("OK")
