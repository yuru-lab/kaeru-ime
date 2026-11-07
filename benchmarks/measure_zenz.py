#!/usr/bin/env python3
import json, subprocess, time, pathlib, resource
root=pathlib.Path(__file__).resolve().parent.parent
exe=root/'.experiments/llama-build/bin/llama-completion'
model=root/'models/zenz-v3.2-xsmall-Q5_K_M.gguf'
cases=[('basic','', 'キョウハイイテンキデス'),('bridge','川を渡るために','ハシ'),('chopsticks','ご飯を食べるために','ハシ'),('sushi','','スシヲタベル'),('work','仕事の資料を','セイリスル')]
results=[]
for cycle in range(2):
 for label,context,reading in cases:
  prompt=('\uee02'+context if context else '')+'\uee00'+reading+'\uee01'
  cmd=[str(exe),'-m',str(model),'-f','/dev/stdin','-n','64','-c','256','-t','2','-ngl','0','--temp','0','--no-warmup','--no-display-prompt','--simple-io','-no-cnv','--override-kv','tokenizer.ggml.pre=str:gpt-2']
  t=time.perf_counter();p=subprocess.run(cmd,input=prompt,capture_output=True,text=True,timeout=30); elapsed=(time.perf_counter()-t)*1000
  r={'cycle':cycle,'case':label,'context':context,'reading':reading,'argv':cmd,'wall_ms':elapsed,'stdout':p.stdout,'returncode':p.returncode,'process_maxrss_kib_cumulative':resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss}
  (root/f'.experiments/zenz-stdin-{cycle}-{label}.stderr').write_text(p.stderr)
  results.append(r);print(json.dumps(r,ensure_ascii=False),flush=True)
(root/'artifacts/zenz-cli-stdin-measurements.json').write_text(json.dumps(results,ensure_ascii=False,indent=2))
