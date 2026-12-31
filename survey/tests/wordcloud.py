from wordcloud import WordCloud
assert WordCloud(width=200,height=100).generate("gene cell rna gene cell gene").to_array().std()>1
print("OK")
