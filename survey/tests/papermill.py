import nbformat, papermill
nb=nbformat.v4.new_notebook(metadata={"kernelspec":{"name":"python3","display_name":"p","language":"python"}}); c=nbformat.v4.new_code_cell("x = 1"); c.metadata["tags"]=["parameters"]; nb.cells=[c,nbformat.v4.new_code_cell("print(x*2)")]
nbformat.write(nb,"a.ipynb"); r=papermill.execute_notebook("a.ipynb","b.ipynb",parameters={"x":21},progress_bar=False); assert r.cells[-1].outputs[0].text.strip()=="42"
print("OK")
