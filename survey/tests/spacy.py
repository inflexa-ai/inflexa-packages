import spacy
n=spacy.blank("en"); n.add_pipe("sentencizer"); d=n("The gene TP53 is mutated. It isn't rare."); assert len(list(d.sents))==2 and d[2].text=="TP53"
print("OK")
