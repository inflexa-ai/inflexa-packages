import openmm as mm
from openmm import unit
s=mm.System(); s.addParticle(1); s.addParticle(1); f=mm.HarmonicBondForce(); f.addBond(0,1,.1,1000); s.addForce(f); c=mm.Context(s,mm.VerletIntegrator(.001)); c.setPositions([[0,0,0],[.2,0,0]]); e=c.getState(getEnergy=True).getPotentialEnergy().value_in_unit(unit.kilojoule_per_mole); assert abs(e-5)<1e-3
print("OK")
