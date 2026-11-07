#!/usr/bin/env python3
"""Synthetic-only real CPU tests. No user data, sockets, or prompt argv."""
import json, os, select, struct, subprocess, time
from pathlib import Path
ROOT=Path(__file__).resolve().parents[2]
BIN=ROOT/'.experiments/resident_zenz/resident-zenz'
MODEL=ROOT/'models/zenz-v3.2-xsmall-Q5_K_M.gguf'
def receive(p, timeout=65):
    if not select.select([p.stdout],[],[],timeout)[0]: raise TimeoutError('worker response')
    def exact(n):
        b=b''
        while len(b)<n:
            c=os.read(p.stdout.fileno(),n-len(b))
            if not c: raise EOFError('worker exited')
            b+=c
        return b
    n,=struct.unpack('<I',exact(4)); assert 24<=n<=65536
    b=exact(n); version,kind,reserved,rid,status,us=struct.unpack('<BBHQIQ',b[:24]);assert (version,kind,reserved)==(1,128,0)
    return dict(id=rid,status=status,elapsed_us=us,text=b[24:].decode())
def send(p,rid,kind=1,prompt='\uee02\uee00キョウハイイテンキデス\uee01',deadline=60000,tokens=32):
    b=struct.pack('<BBHQ',1,kind,0,rid)
    if kind==1:b+=struct.pack('<II',deadline,tokens)+prompt.encode()
    p.stdin.write(struct.pack('<I',len(b))+b);p.stdin.flush()
def start(override):
    t=time.monotonic();p=subprocess.Popen([str(BIN),str(MODEL)]+(['--experimental-gpt2-override'] if override else []),stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE,bufsize=0)
    return p,receive(p),round((time.monotonic()-t)*1000,2)
def main():
    results={}
    p,r,ms=start(False);results['default_load']={**r,'startup_ms':ms};assert r['status']==5;p.wait(timeout=10)
    p,r,ms=start(True);results['experimental_startup']={**r,'startup_ms':ms};assert r['status']==0
    results['multiple_requests']=[]
    for rid,reading in enumerate(['キョウハイイテンキデス','トウキョウニイキマス','アシタノカイギ'],1):
        send(p,rid,prompt='\uee02\uee00'+reading+'\uee01');r=receive(p);assert r['id']==rid and r['status']==0;r['synthetic_reading']=reading;results['multiple_requests'].append(r)
    send(p,4,deadline=1,tokens=128);r=receive(p);assert r['id']==4 and r['status']==4;results['deadline']=r
    send(p,5,prompt='\uee02'+'これは公開された合成テストです。'*30+'\uee00キョウハイイテンキデス\uee01',tokens=128);time.sleep(.005);t=time.monotonic();send(p,5,kind=2);r=receive(p);assert r['id']==5 and r['status']==3;results['cancel']={**r,'cancel_roundtrip_ms':round((time.monotonic()-t)*1000,2)}
    send(p,6);r=receive(p);assert r['id']==6 and r['status']==0;results['after_interruptions']=r
    send(p,7,deadline=0);r=receive(p);assert r['status']==1;results['invalid_deadline']=r
    send(p,8,tokens=128);send(p,9);a=receive(p);assert a['id']==9 and a['status']==2;send(p,8,kind=2);b=receive(p);assert b['id']==8 and b['status']==3;results['busy']=[a,b]
    send(p,0,kind=3);p.stdin.close();p.wait(timeout=10);assert p.returncode==0
    results['pid_retained_for_all_inference']=p.pid
    p,r,_=start(True);p.stdin.write(struct.pack('<I',65537));p.stdin.flush();r=receive(p);assert r['status']==1;p.wait(timeout=10);results['oversize_frame']=r
    p,r,_=start(True);p.stdin.write(struct.pack('<I',32)+b'x');p.stdin.close();p.wait(timeout=10);assert p.returncode==0;results['truncated_frame_exit']=p.returncode
    print(json.dumps(results,ensure_ascii=False,indent=2))
if __name__=='__main__':main()
