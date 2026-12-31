from streamlit.testing.v1 import AppTest
a=AppTest.from_string("import streamlit as st\nx=st.number_input('n',value=2)\nst.write(f'r {x*2}')").run(); assert not a.exception and a.markdown[0].value=="r 4"
print("OK")
