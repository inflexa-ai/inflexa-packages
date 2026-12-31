import numpy as np, keras
keras.utils.set_random_seed(1); x=np.linspace(0,1,64)[:,None]; m=keras.Sequential([keras.layers.Input((1,)),keras.layers.Dense(1)]); m.compile(keras.optimizers.SGD(.5),"mse"); h=m.fit(x,3*x+1,epochs=60,verbose=0); assert h.history["loss"][-1]<.01
print("OK")
