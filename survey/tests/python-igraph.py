import igraph as ig
g=ig.Graph.Famous("Zachary"); assert g.vcount()==34 and len(g.community_multilevel())>=2
print("OK")
