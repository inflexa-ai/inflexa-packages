import gemmi
c=gemmi.UnitCell(10,10,10,90,90,90); assert abs(c.volume-1000)<1e-6 and gemmi.find_spacegroup_by_name("P 21 21 21").number==19
print("OK")
