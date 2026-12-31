import ray
ray.init(num_cpus=2,include_dashboard=False,object_store_memory=80*1024*1024)
@ray.remote
def f(x): return x*x
assert ray.get([f.remote(i) for i in range(4)])==[0,1,4,9]; ray.shutdown()
print("OK")
