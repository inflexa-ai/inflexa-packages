import torch; from monai.networks.nets import UNet; from monai.losses import DiceLoss
o=UNet(spatial_dims=2,in_channels=1,out_channels=1,channels=(4,8),strides=(2,))(torch.zeros(1,1,16,16)); assert o.shape==(1,1,16,16) and DiceLoss()(torch.ones(1,1,4,4),torch.ones(1,1,4,4))<1e-4
print("OK")
