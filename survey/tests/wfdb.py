import numpy as np, wfdb
s=np.sin(np.arange(1000)/20)[:,None]; wfdb.wrsamp("a",fs=250,units=["mV"],sig_name=["I"],p_signal=s,fmt=["16"]); assert abs(wfdb.rdrecord("a").p_signal-s).max()<.01
print("OK")
