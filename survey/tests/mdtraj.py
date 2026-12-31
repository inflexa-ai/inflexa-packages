import mdtraj as md, numpy as np
t=md.Topology(); c=t.add_chain(); r=t.add_residue("ALA",c); [t.add_atom("CA",md.element.carbon,r) for _ in range(2)]
j=md.Trajectory(np.array([[[0,0,0],[.3,.4,0]]]),t); assert abs(md.compute_distances(j,[[0,1]])[0,0]-.5)<1e-6; j.save_dcd("a.dcd"); assert md.load("a.dcd",top=t).n_frames==1
print("OK")
