from ase.build import bulk; from ase.calculators.emt import EMT
a=bulk("Cu","fcc",a=3.6); a.calc=EMT(); assert -.1<a.get_potential_energy()<.1 and len(a*(2,2,2))==8
print("OK")
