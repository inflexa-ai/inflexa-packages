import nbformat; from nbclient import NotebookClient
nb=nbformat.v4.new_notebook(); nb.cells=[nbformat.v4.new_code_cell("print(6*7)")]; NotebookClient(nb,kernel_name="python3").execute(); assert nb.cells[0].outputs[0].text.strip()=="42"
print("OK")
