#!/usr/bin/env python3
import json, subprocess, time, pathlib, urllib.request, os
root=pathlib.Path(__file__).resolve().parent.parent
exe=root/'.experiments/llama-build/bin/llama-server'; model=root/'models/zenz-v3.2-xsmall-Q5_K_M.gguf'
cmd=[str(exe),'-m',str(model),'-c','256','-t','2','-ngl','0','--no-warmup','--host','127.0.0.1','--port','18765','--parallel','1','--override-kv','tokenizer.ggml.pre=str:gpt-2']
log=open(root/'.experiments/zenz-server.log','w');t=time.perf_counter();p=subprocess.Popen(cmd,stdout=log,stderr=log)
def get(path,payload=None):
 req=urllib.request.Request('http://127.0.0.1:18765'+path,data=None if payload is None else json.dumps(payload).encode(),headers={'Content-Type':'application/json'})
 return json.load(urllib.request.urlopen(req,timeout=20))
try:
 for _ in range(600):
  if p.poll() is not None:raise RuntimeError('Server exited '+str(p.returncode))
  try:
   if get('/health').get('status')=='ok':break
  except Exception:pass
  time.sleep(.05)
 else:raise RuntimeError('server readiness timeout')
 ready=(time.perf_counter()-t)*1000; cases=[('basic','','キョウハイイテンキデス'),('bridge','川を渡るために','ハシ'),('chopsticks','ご飯を食べるために','ハシ'),('sushi','','スシヲタベル'),('work','仕事の資料を','セイリスル')];runs=[]
 for cycle in range(3):
  for label,context,reading in cases:
   prompt=('\uee02'+context if context else '')+'\uee00'+reading+'\uee01';start=time.perf_counter();r=get('/completion',{'prompt':prompt,'n_predict':64,'temperature':0,'cache_prompt':False,'seed':42}); elapsed=(time.perf_counter()-start)*1000
   runs.append({'cycle':cycle,'case':label,'context':context,'reading':reading,'wall_ms':elapsed,'content':r.get('content'),'timings':r.get('timings'),'stop':r.get('stop'),'stopped_eos':r.get('stopped_eos'),'stopped_limit':r.get('stopped_limit')});print(json.dumps(runs[-1],ensure_ascii=False),flush=True)
 status=pathlib.Path(f'/proc/{p.pid}/status').read_text()
 probes=['ハシ','箸、橋。','キョウハイイテンキデス','\uee02川を渡るために\uee00ハシ\uee01','\uee07です。\uee00ハシ\uee01','abc 123!?']; tokenization=[{'text':text,'result':get('/tokenize',{'content':text,'add_special':False,'with_pieces':True})} for text in probes]
 report={'tokenization_probes':tokenization,'argv':cmd,'startup_to_health_ms':ready,'server_status_memory':[s for s in status.splitlines() if s.startswith(('VmRSS:','VmHWM:'))],'runs':runs}
 (root/'artifacts/zenz-server-measurements.json').write_text(json.dumps(report,ensure_ascii=False,indent=2))
finally:
 p.terminate()
 try:p.wait(timeout=10)
 except subprocess.TimeoutExpired:p.kill();p.wait()
 log.close()
