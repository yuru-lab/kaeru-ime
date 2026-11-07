#!/usr/bin/env python3
"""Synthetic real-Mozc candidate smoke evaluation. Tooling only, not the Rust core.

Never edits the predeclared case set or trains the model. Saves every observed
candidate list, model update, fallback and error. No user inputs are collected.
"""
import argparse
import hashlib
import json
import subprocess
import struct
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

def run_json(command, timeout=30, stdin_text=None):
    started = time.perf_counter()
    completed = subprocess.run(command, input=stdin_text, capture_output=True, text=True, timeout=timeout)
    elapsed = (time.perf_counter()-started)*1000
    lines = [json.loads(line) for line in completed.stdout.splitlines() if line.strip()]
    return completed, lines, elapsed


def native_packet(kind, request_id, payload=b''):
    body = struct.pack('<BBHQ', 1, kind, 0, request_id) + payload
    if len(body) > 4096:
        raise ValueError('Native request frame exceeds limit')
    return struct.pack('<I', len(body)) + body


def native_responses(data):
    responses = []
    offset = 0
    while offset < len(data):
        if len(data) - offset < 4:
            raise ValueError('Truncated native response prefix')
        size, = struct.unpack_from('<I', data, offset)
        offset += 4
        if not 24 <= size <= 512 * 1024 or size > len(data) - offset:
            raise ValueError('Invalid native response frame length')
        version, kind, reserved, request_id, status, elapsed_us = struct.unpack_from('<BBHQIQ', data, offset)
        if (version, kind, reserved) != (1, 0x80, 0):
            raise ValueError('Invalid native response header')
        body = data[offset + 24:offset + size].decode('utf-8')
        responses.append((request_id, status, elapsed_us, body))
        offset += size
    return responses


def run_native(reading, timeout=30):
    # Deliberately retain the original cold-per-case methodology. The persistent
    # executable is started and reaped anew here, not shared between cases.
    payload = struct.pack('<II', 16, 0) + reading.encode('utf-8')
    request = native_packet(1, 1, payload) + native_packet(3, 2)
    started = time.perf_counter()
    completed = subprocess.run([str(ROOT/'native/mozc_bridge/run.sh')], input=request,
                               capture_output=True, timeout=timeout)
    elapsed = (time.perf_counter() - started) * 1000
    completed.stderr = completed.stderr.decode('utf-8', errors='replace')
    if completed.returncode:
        return completed, [], elapsed
    responses = native_responses(completed.stdout)
    if (len(responses) != 3 or responses[0][0:2] != (0, 0) or responses[0][3] != 'ready'
            or responses[1][0:2] != (1, 0) or responses[2][0:2] != (2, 0)
            or responses[2][3] != 'shutdown'):
        raise ValueError('Native readiness, conversion, or shutdown response invalid')
    return completed, [json.loads(responses[1][3])], elapsed


def verify_native_baseline(segment, update):
    expected=[candidate['index'] for candidate in segment['candidates']]
    if (update['segment_index']!=segment['index'] or update['candidate_order']!=expected
            or update['selected_text']!=segment['candidates'][0]['text']):
        raise AssertionError('Native baseline changed candidate identity, order, or selected text')


def verify_assisted_updates(segment, updates, mozc_revision):
    if not updates or updates[0]['phase']!='base':
        raise AssertionError('Assistance is missing its initial native baseline')
    verify_native_baseline(segment, updates[0])
    final=updates[-1]
    if final['detail']=='reranking_pending' or final['phase'] not in ['base','reranked']:
        raise AssertionError('Assistance has no terminal result')
    if updates[0]['detail']=='reranking_pending' and len(updates)<2:
        raise AssertionError('Pending baseline cannot count as an assisted result')
    for update in updates:
        if (update['revision']!=updates[0]['revision'] or update['segment_index']!=segment['index']
                or update['mozc_revision']!=mozc_revision):
            raise AssertionError('Assistance changed its source/segment/request identity')
    expected=[c['index'] for c in segment['candidates']]
    actual=final['candidate_order']
    if sorted(actual)!=sorted(expected):
        raise AssertionError('Candidate index identity was lost')
    by_index={c['index']:c['text'] for c in segment['candidates']}
    if final['selected_text']!=by_index[actual[0]]:
        raise AssertionError('Selected text disagrees with leading native candidate index')
    if final['phase']=='base':
        verify_native_baseline(segment,final)
    allowed=list(dict.fromkeys(c['text'] for c in segment['candidates']))[:8]
    tail=[c['index'] for c in segment['candidates'] if c['text'] not in allowed]
    if final['selected_text'] not in allowed or (actual!=expected and tail and actual[-len(tail):]!=tail):
        raise AssertionError('Assistance promoted or reordered candidates outside its allowed surfaces')
    for surface in allowed:
        original_group=[c['index'] for c in segment['candidates'] if c['text']==surface]
        output_group=[index for index in actual if by_index[index]==surface]
        if output_group!=original_group:
            raise AssertionError('Assistance reordered duplicate-surface candidate identities')
    return final


def summarize(observations):
    eligible=[r for r in observations if r.get('quality_comparison')]
    paired=[r for r in eligible if r.get('assisted_matches_preference') is not None]
    return {
        'cases_total':len(observations),
        'predeclared_preference_cases':sum(r.get('preferred_text') is not None for r in observations),
        'native_snapshots_saved':sum('snapshot_path' in r for r in observations),
        'native_eligible_single_segment_preference_cases':len(eligible),
        'assisted_observed_cases':len(paired),
        'assisted_missing_cases':[r['id'] for r in eligible if r.get('assisted_matches_preference') is None],
        'baseline_matches_all_eligible':sum(bool(r.get('baseline_matches_preference')) for r in eligible),
        'assisted_matches_observed':sum(bool(r.get('assisted_matches_preference')) for r in paired),
        'improved_cases':[r['id'] for r in paired if not r['baseline_matches_preference'] and r['assisted_matches_preference']],
        'worsened_cases':[r['id'] for r in paired if r['baseline_matches_preference'] and not r['assisted_matches_preference']],
        'preferred_surface_missing_top8':[r['id'] for r in eligible if not r['target_in_model_top8']],
        'multisegment_quality_exclusions':[r['id'] for r in observations if r.get('status')=='multisegment_structure_only'],
        'errors':[r['id'] for r in observations if r['status'] not in ['observed','multisegment_structure_only']],
    }


def main():
    parser=argparse.ArgumentParser()
    parser.add_argument('--with-model',action='store_true',help='Explicit zenz tokenizer-override experiment')
    parser.add_argument('--budget-ms',type=int,default=500)
    parser.add_argument('--output',default='artifacts/mozc-smoke-evaluation-stdio.json')
    args=parser.parse_args()
    data_path=ROOT/'eval/mozc_smoke_cases.json'
    data=json.loads(data_path.read_text())
    snapshot_dir=ROOT/'artifacts/mozc_snapshots_stdio';snapshot_dir.mkdir(exist_ok=True)
    executable=ROOT/'target/release/kaeru-ime'
    runtime=ROOT/'.experiments/llama-build/bin/llama-completion'
    model=ROOT/'models/zenz-v3.2-xsmall-Q5_K_M.gguf'
    model_args=[]
    if args.with_model:
        if not runtime.is_file() or not model.is_file():
            raise SystemExit('Requested model/runtime missing; do not substitute a mock')
        model_args=['--llama-cli',str(runtime),'--model',str(model),'--zenz','--zenz-tokenizer-compat','--budget-ms',str(args.budget_ms)]
    observations=[]
    for case in data['cases']:
        item={**case,'status':'pending'}
        try:
            native,outputs,native_ms=run_native(case['reading'])
            item['native_process_ms']=native_ms
            item['native_exit']=native.returncode
            if native.returncode or len(outputs)!=1:
                item.update(status='native_error',stderr=native.stderr[-4000:]);observations.append(item);continue
            snapshot=outputs[0]
            snapshot_path=snapshot_dir/(case['id']+'.json')
            snapshot_path.write_text(json.dumps(snapshot,ensure_ascii=False,indent=2))
            item['snapshot_path']=str(snapshot_path.relative_to(ROOT))
            item['mozc_revision']=snapshot['mozc_revision']
            item['native_internal_timings']=snapshot.get('timings')
            item['segments']=len(snapshot['segments'])
            item['baseline_text']=''.join(segment['candidates'][0]['text'] for segment in snapshot['segments'])
            item['quality_comparison']=len(snapshot['segments'])==1 and case['preferred_text'] is not None
            item['baseline_matches_preference']=item['baseline_text']==case['preferred_text'] if item['quality_comparison'] else None
            item['assisted_matches_preference']=None
            if item['quality_comparison']:
                known_surfaces=list(dict.fromkeys(c['text'] for c in snapshot['segments'][0]['candidates']))
                item['target_in_snapshot']=case['preferred_text'] in known_surfaces
                item['target_in_model_top8']=case['preferred_text'] in known_surfaces[:8]
            item['structure_verified']=False
            item['baseline_updates']=[];item['rust_import_process_ms']=[]
            for segment in snapshot['segments']:
                baseline,base_updates,rust_ms=run_json([str(executable),'mozc-import',str(snapshot_path),'--segment',str(segment['index'])])
                item['rust_import_process_ms'].append(rust_ms)
                if baseline.returncode or len(base_updates)!=1:
                    raise RuntimeError('Rust baseline import failed: '+baseline.stderr[-4000:])
                verify_native_baseline(segment,base_updates[0])
                item['baseline_updates'].append(base_updates[0])
            item['structure_verified']=True
            if len(snapshot['segments'])!=1:
                item.update(status='multisegment_structure_only',quality_comparison=False)
                observations.append(item);continue
            candidates=snapshot['segments'][0]['candidates']
            distinct=list(dict.fromkeys(c['text'] for c in candidates))
            target=case['preferred_text']
            item['target_in_snapshot']=target in distinct if target else None
            item['target_in_model_top8']=target in distinct[:8] if target else None
            item['quality_comparison']=target is not None
            item['baseline_matches_preference']=item['baseline_text']==target if target else None
            item['assisted_matches_preference']=None
            if args.with_model:
                ai,updates,ai_ms=run_json([str(executable),'mozc-import',str(snapshot_path),'--context-stdin',*model_args], stdin_text=case['context'])
                item['rust_model_process_ms']=ai_ms
                item['model_updates']=updates
                if ai.returncode or not updates:
                    item.update(status='model_process_error',stderr=ai.stderr[-4000:]);observations.append(item);continue
                final=verify_assisted_updates(snapshot['segments'][0],updates,snapshot['mozc_revision'])
                item['assisted_text']=final['selected_text']
                item['model_phase']=final['phase'];item['model_detail']=final['detail']
                item['rust_model_total_us']=final['total_us']
            else:
                item['assisted_text']=item['baseline_text']
            item['baseline_matches_preference']=item['baseline_text']==target if target else None
            item['assisted_matches_preference']=item['assisted_text']==target if target else None
            item['status']='observed'
        except Exception as error:
            item.update(status='error',error=str(error))
        observations.append(item)
        print(json.dumps({k:item.get(k) for k in ['id','status','baseline_text','assisted_text','model_detail']},ensure_ascii=False),flush=True)
    summary=summarize(observations)
    report={'suite_sha256':hashlib.sha256(data_path.read_bytes()).hexdigest(),'suite_note':data['purpose'],
        'baseline_context_scope':'reading-only standalone converter with isolated incognito profile; no prior-session context/history',
        'assisted_context_scope':'same exported candidates plus synthetic left context supplied only to zenz',
        'model_enabled':args.with_model,'model_mode':'explicit tokenizer override compatibility experiment' if args.with_model else 'disabled',
        'budget_ms':args.budget_ms,'timing_scope':'per-case cold native process with framed stdin conversion/shutdown and separate Rust/model process; not resident OS input latency',
        'not_claimed':['representative quality accuracy','P95 30ms target','production Mozc OS integration','full-sentence N-best rescoring','full ordinary-Mozc session comparison with equivalent context/history'],
        'summary':summary,'observations':observations}
    output=ROOT/args.output;output.parent.mkdir(exist_ok=True);output.write_text(json.dumps(report,ensure_ascii=False,indent=2))
    print(json.dumps(summary,ensure_ascii=False,indent=2))
    if summary['errors']:raise SystemExit(1)

if __name__=='__main__':main()
