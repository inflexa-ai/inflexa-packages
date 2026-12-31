import MDAnalysis as m, numpy as np
from MDAnalysis.lib.distances import distance_array
u=m.Universe.empty(3,trajectory=True); u.atoms.positions=np.array([[0,0,0],[3,4,0],[0,0,1]],"float32"); d=distance_array(u.atoms.positions,u.atoms.positions); assert abs(d[0,1]-5)<1e-5; u.atoms.write("a.xyz")
print("OK")
