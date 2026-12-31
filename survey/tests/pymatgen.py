from pymatgen.core import Structure, Lattice, Composition; from pymatgen.symmetry.analyzer import SpacegroupAnalyzer
s=Structure.from_spacegroup("Fm-3m",Lattice.cubic(5.69),["Na","Cl"],[[0,0,0],[.5,.5,.5]]); assert len(s)==8 and SpacegroupAnalyzer(s).get_space_group_number()==225 and abs(Composition("H2O").weight-18.015)<.01
print("OK")
