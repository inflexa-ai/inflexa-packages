import cvxpy as cp
x=cp.Variable(2); p=cp.Problem(cp.Minimize(cp.sum_squares(x-[1,2])),[cp.sum(x)==1]); p.solve(); assert abs(x.value[0])<1e-3 and abs(x.value[1]-1)<1e-3
print("OK")
