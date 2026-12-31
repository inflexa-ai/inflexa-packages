import pyopenms as o
s=o.AASequence.fromString("PEPTIDE"); assert abs(s.getMonoWeight()-799.36)<.01
print("OK")
