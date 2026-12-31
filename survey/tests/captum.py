import torch; from captum.attr import IntegratedGradients
m=torch.nn.Linear(3,1,bias=False); a=IntegratedGradients(m).attribute(torch.ones(1,3)); assert torch.allclose(a,m.weight.detach().double().to(a.dtype),atol=1e-4)
print("OK")
