import torch; from torch_geometric.data import Data; from torch_geometric.nn import GCNConv
d=Data(x=torch.ones(3,4),edge_index=torch.tensor([[0,1,1,2],[1,0,2,1]])); assert GCNConv(4,2)(d.x,d.edge_index).shape==(3,2)
print("OK")
