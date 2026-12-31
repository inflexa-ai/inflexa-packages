import json,sys,collections,glob
for f in sorted(glob.glob(sys.argv[1]+'/*/record.json')):
    r=json.load(open(f)); i=r.get('installed') or {}
    if len(sys.argv)>2 and r['id'] not in sys.argv[2:]: continue
    print('=====',r['identity']['arch'],r['id'],'->',r['result'],'| hand:',r['with_test_by_hand'],'| s',r['seconds'],(r.get('cause') or {}).get('key'),(r.get('cause') or {}).get('sentence','')[:200], r.get('trace','')[-900:])
    print('  runs',[(x['rc'],x['step'],x['seconds'],x['steps'],round((x['downloaded'] or 0)/1e6),x['oom_kills']) for x in r['runs']])
    print('  way',r.get('way_out'),'told',r.get('told')); print('  res',{k:(round(v['memory']/2**20),v['oom_kills']) for k,v in r['resources'].items()},round(r['disk_peak']/2**20))
    print('  inst',{k:v for k,v in i.items() if k!='about'},{k:v for k,v in i.get('about',{}).items() if k not in('requires','Imports','Suggests','Depends','LinkingTo')})
    print('  uses',dict(collections.Counter((u['what'],u.get('part'),u['state'],u.get('fault')) for u in r['uses'])))
    for k,n in collections.Counter((u['cause']['key'],u.get('fault'),u.get('part'),u['cause']['sentence'][:160]) for u in r['uses'] if u.get('cause')).most_common(12): print('    ',n,k)
