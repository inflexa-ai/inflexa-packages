import jax, jax.numpy as jnp, numpyro, numpyro.distributions as dist; from numpyro.infer import MCMC, NUTS
def f(y): numpyro.sample("y",dist.Normal(numpyro.sample("m",dist.Normal(0,10)),1),obs=y)
m=MCMC(NUTS(f),num_warmup=200,num_samples=200,progress_bar=False); m.run(jax.random.PRNGKey(1),jnp.array([2.9,3.1,3.0,3.2,2.8]*5)); assert abs(m.get_samples()["m"].mean()-3)<.6
print("OK")
