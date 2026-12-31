from nltk.stem import PorterStemmer; from nltk.util import ngrams; from nltk.metrics import edit_distance
assert PorterStemmer().stem("running")=="run" and list(ngrams([1,2,3],2))==[(1,2),(2,3)] and edit_distance("kitten","sitting")==3
print("OK")
