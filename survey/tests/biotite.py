import biotite.sequence as s, biotite.sequence.align as a
m=a.SubstitutionMatrix.std_protein_matrix(); r=a.align_optimal(s.ProteinSequence("MKTAYIAK"),s.ProteinSequence("MKTAIAK"),m)[0]; assert r.score>20
print("OK")
