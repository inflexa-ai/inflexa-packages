from bokeh.plotting import figure; from bokeh.embed import file_html; from bokeh.resources import INLINE
p=figure(); p.line([1,2,3],[4,5,6]); assert len(file_html(p,INLINE,"t"))>10000
print("OK")
