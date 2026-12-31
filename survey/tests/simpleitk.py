import numpy as np, SimpleITK as sitk
a=np.zeros((20,20),"float32"); a[5:15,5:15]=1; i=sitk.GetImageFromArray(a); assert sitk.GetArrayFromImage(sitk.OtsuThreshold(i,0,1)).sum()==100
print("OK")
