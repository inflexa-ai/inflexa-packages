import pulp
p=pulp.LpProblem("p",pulp.LpMaximize); x=pulp.LpVariable("x",0,4); y=pulp.LpVariable("y",0); p+=x+2*y; p+=x+y<=5; assert p.solve(pulp.PULP_CBC_CMD(msg=0))==1 and pulp.value(p.objective)==10
print("OK")
