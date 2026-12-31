import mappy, random
random.seed(1); s="".join(random.choice("ACGT") for _ in range(5000)); a=mappy.Aligner(seq=s,preset="sr"); h=next(a.map(s[1000:1200])); assert h.r_st==1000
print("OK")
