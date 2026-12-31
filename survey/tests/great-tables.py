import pandas as pd; from great_tables import GT
assert "<table" in GT(pd.DataFrame({"g":["a"],"x":[1.234]})).fmt_number("x",decimals=1).as_raw_html()
print("OK")
