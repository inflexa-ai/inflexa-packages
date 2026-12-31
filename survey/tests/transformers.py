from transformers import BertConfig, BertModel
import torch
m=BertModel(BertConfig(vocab_size=50,hidden_size=16,num_hidden_layers=1,num_attention_heads=2,intermediate_size=16)).eval(); o=m(torch.arange(6)[None]); assert o.last_hidden_state.shape==(1,6,16)
print("OK")
