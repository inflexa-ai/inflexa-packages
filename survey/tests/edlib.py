import edlib
r=edlib.align("telephone","elephant",task="path"); assert r["editDistance"]==3
print("OK")
