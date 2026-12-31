from gensim.corpora import Dictionary; from gensim.models import LdaModel, Word2Vec
t=[["gene","cell"],["cell","rna"],["stock","bank"],["bank","money"]]*20; d=Dictionary(t); assert LdaModel([d.doc2bow(x) for x in t],2,d,random_state=1).num_topics==2 and Word2Vec(t,vector_size=8,min_count=1,seed=1,workers=1).wv["gene"].shape==(8,)
print("OK")
