import numpy as np, pydicom; from pydicom.dataset import FileDataset, FileMetaDataset; from pydicom.uid import ExplicitVRLittleEndian, generate_uid
m=FileMetaDataset(); m.TransferSyntaxUID=ExplicitVRLittleEndian; m.MediaStorageSOPClassUID=generate_uid(); m.MediaStorageSOPInstanceUID=generate_uid(); d=FileDataset("a.dcm",{},file_meta=m,preamble=b"\0"*128)
d.Rows=d.Columns=2; d.SamplesPerPixel=1; d.PhotometricInterpretation="MONOCHROME2"; d.BitsAllocated=d.BitsStored=16; d.HighBit=15; d.PixelRepresentation=0; d.PixelData=np.array([[1,2],[3,4]],"uint16").tobytes(); d.save_as("a.dcm"); assert pydicom.dcmread("a.dcm").pixel_array.tolist()==[[1,2],[3,4]]
print("OK")
