from sktime.datasets import load_airline; from sktime.forecasting.naive import NaiveForecaster
y=load_airline(); assert len(NaiveForecaster(strategy="last",sp=12).fit(y).predict(fh=[1,2,3]))==3
print("OK")
