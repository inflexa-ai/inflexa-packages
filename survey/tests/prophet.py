import pandas as pd, numpy as np
from prophet import Prophet
d=pd.DataFrame({"ds":pd.date_range("2024-01-01",periods=200),"y":np.arange(200.)}); m=Prophet(weekly_seasonality=False,daily_seasonality=False,yearly_seasonality=False).fit(d); f=m.predict(m.make_future_dataframe(10)); assert abs(f.yhat.iloc[-1]-209)<5
print("OK")
