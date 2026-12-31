import numpy as np, mne
i=mne.create_info(2,200.,"eeg"); t=np.arange(2000)/200; r=mne.io.RawArray(np.vstack([np.sin(2*np.pi*10*t),np.sin(2*np.pi*40*t)])*1e-6,i,verbose=False).filter(None,20,verbose=False); d=r.get_data()[:,500:1500]; assert d[0].std()>10*d[1].std()
print("OK")
