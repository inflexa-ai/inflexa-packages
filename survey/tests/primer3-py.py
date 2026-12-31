import primer3
assert 40<primer3.calc_tm("GTAAAACGACGGCCAGT")<65 and primer3.calc_hairpin("CCCCCATCCGATCAGGGGG").structure_found
print("OK")
