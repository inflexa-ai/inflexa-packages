from sentence_transformers import util
import torch
s=util.cos_sim(torch.tensor([[1.,0.]]),torch.tensor([[1.,0.],[0.,1.]])); assert abs(s[0,0]-1)<1e-6 and abs(s[0,1])<1e-6
print("OK")
