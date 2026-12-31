import numpy as np, nibabel as nib
nib.save(nib.Nifti1Image(np.arange(8.).reshape(2,2,2),np.eye(4)),"a.nii.gz"); assert nib.load("a.nii.gz").get_fdata().sum()==28
print("OK")
