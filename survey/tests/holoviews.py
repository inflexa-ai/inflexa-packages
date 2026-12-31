import holoviews as hv
hv.extension("matplotlib"); hv.save(hv.Curve([1,2,3])*hv.Scatter([1,2,3]),"a.png",backend="matplotlib")
import os; assert os.path.getsize("a.png")>1000
print("OK")
