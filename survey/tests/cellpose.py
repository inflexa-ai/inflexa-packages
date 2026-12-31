import numpy as np
from cellpose import dynamics, metrics
m=np.zeros((60,60),"uint16"); y,x=np.ogrid[:60,:60]; m[(y-20)**2+(x-20)**2<100]=1; m[(y-45)**2+(x-45)**2<80]=2
assert metrics.average_precision([m],[m])[0].min()==1
import torch; f=dynamics.labels_to_flows([m],device=torch.device("cpu"))[0]; assert f.shape[-2:]==(60,60) and abs(f[2:4]).max()>0
print("OK")
