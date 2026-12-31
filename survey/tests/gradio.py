import gradio as gr
with gr.Blocks() as b:
    i=gr.Number(); o=gr.Number(); i.change(lambda x:x*2,i,o)
assert len(b.get_config_file()["components"])>=2 and gr.Interface(lambda x:x+1,"number","number")(2)==3
print("OK")
