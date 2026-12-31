import torch, segmentation_models_pytorch as smp
assert smp.Unet("resnet18",encoder_weights=None,classes=2).eval()(torch.zeros(1,3,64,64)).shape==(1,2,64,64)
print("OK")
