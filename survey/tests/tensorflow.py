import tensorflow as tf, numpy as np
tf.keras.utils.set_random_seed(1); x=np.linspace(-1,1,200)[:,None].astype("float32"); m=tf.keras.Sequential([tf.keras.Input((1,)),tf.keras.layers.Dense(1)]); m.compile(tf.keras.optimizers.SGD(.1),"mse"); m.fit(x,3*x+1,epochs=40,verbose=0); assert abs(m.predict(np.array([[0.5]],"float32"),verbose=0)[0,0]-2.5)<.2
print("OK")
