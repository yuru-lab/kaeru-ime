#!/usr/bin/env python3
"""Bounded, synthetic resident Mozc + zenz JSONL evaluation (not OS IME latency).

Only the fixed public fixture and clearly synthetic privacy canaries are sent.
Readings/context travel over stdin, never argv. /proc reads are restricted to the
three processes this harness started and verified, not unrelated processes.
"""
import argparse
from collections import Counter
from datetime import datetime, timezone
import hashlib
import json
import math
import os
from pathlib import Path
import selectors
import signal
import subprocess
import sys
import threading
import uuid
import time

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'eval'))
from run_mozc_smoke import verify_assisted_updates  # shared identity invariants

FIXTURE_SHA256 = 'e96921d3e131b68af521590d1a45320b6a1c4b285db9141ccb3db8588355e782'
MAX_EVENT_BYTES = 2 * 1024 * 1024
LONG_CONTEXT = ('これは公開された合成の試験文です。' * 12)


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def load_fixture(path):
    raw = path.read_bytes()
    require(hashlib.sha256(raw).hexdigest() == FIXTURE_SHA256, 'Fixed fixture checksum changed')
    data = json.loads(raw)
    cases = data['cases']
    require(len(cases) == 20 and len({c['id'] for c in cases}) == 20, 'Expected 20 distinct fixed cases')
    require(sum(c['preferred_text'] is not None for c in cases) == 17, 'Expected 17 preference cases')
    return data


def verify_sequence(events, request_id, reading, segment_index=0):
    """Reject missing terminal events, stale IDs and any native projection drift."""
    require(bool(events), 'Missing conversion baseline')
    require(all(e.get('event') == 'conversion' for e in events), 'Non-conversion response')
    require(all(e.get('request_id') == request_id for e in events), 'Response request ID changed')
    native = events[0].get('native')
    require(isinstance(native, dict), 'Initial native snapshot missing')
    require(native['backend'] == 'mozc_converter' and native['format_version'] == 1, 'Not real native snapshot format')
    require(native['reading'] == reading, 'Native response reading mismatch')
    segments = native['segments']
    require(segments and ''.join(s['reading'] for s in segments) == reading, 'Native segments changed reading')
    require([s['index'] for s in segments] == list(range(len(segments))), 'Native segment identity mismatch')
    for segment in segments:
        candidates = segment['candidates']
        indices = [c['index'] for c in candidates]
        require(candidates and len(indices) == len(set(indices)), 'Missing or duplicate native candidate indices')
        require(all(0 <= i < segment['total_candidates'] for i in indices), 'Native candidate index out of range')
    require(0 <= segment_index < len(segments), 'Selected segment absent')
    require(events[-1].get('terminal') is True, 'Missing terminal event')
    require(len(events) <= 2, 'Too many conversion events')
    require(all(e.get('terminal') is False for e in events[:-1]), 'Event after terminal result')
    require(all(e.get('native', native) == native for e in events), 'Native snapshot mutated')
    for event in events:
        order = event['order']
        require(event['terminal'] == (order['detail'] != 'reranking_pending'), 'Terminal flag disagrees with detail')
        require(isinstance(event['elapsed_us'], int) and event['elapsed_us'] >= 0, 'Invalid native-inclusive timing')
        expected_full = ''.join(order['selected_text'] if i == segment_index else s['candidates'][0]['text']
                                for i, s in enumerate(segments))
        require(event['full_text'] == expected_full, 'Untouched segment or selected full text changed')
    final = verify_assisted_updates(segments[segment_index], [e['order'] for e in events], native['mozc_revision'])
    require(events[-1]['elapsed_us'] >= events[0]['elapsed_us'], 'Native-inclusive time moved backwards')
    return native, final


def verify_suppressed(event, request_id, canaries, before, after):
    require(event == {'event': 'conversion', 'request_id': request_id, 'terminal': True,
                     'phase': 'suppressed', 'detail': 'sensitive_input_excluded'}, 'Sensitive response exposed input or candidates')
    encoded = json.dumps(event, ensure_ascii=False)
    require(all(c not in encoded for c in canaries), 'Sensitive input echoed')
    for worker in ('mozc', 'model'):
        require(after[worker] == before[worker], 'Sensitive input changed worker counters or process state')


def verify_no_stale(events, newest_id):
    seen_baseline = False
    for event in events:
        if event.get('event') != 'conversion':
            continue
        if event.get('request_id') == newest_id and 'native' in event:
            seen_baseline = True
        elif seen_baseline:
            require(event.get('request_id') == newest_id, 'Old result followed newer baseline')
    require(seen_baseline, 'Newer baseline missing')


def percentile_summary(values):
    """Nearest-rank percentiles; n=100 makes p99 the 99th sorted observation."""
    if not values:
        return {'n': 0, 'p50': None, 'p95': None, 'p99': None, 'max': None}
    values = sorted(values)
    return {'n': len(values), **{f'p{p}': values[max(0, math.ceil(p * len(values) / 100) - 1)] for p in (50, 95, 99)},
            'max': values[-1]}


def summarize_observations(observations):
    eligible = [o for o in observations if o.get('preferred_text') is not None]
    observed = [o for o in eligible if o.get('structure_verified') and o.get('quality_comparison')]
    return {
        'cases_total': len(observations),
        'structure_verified': sum(bool(o.get('structure_verified')) for o in observations),
        'predeclared_preference_cases': len(eligible),
        'paired_observed_cases': len(observed),
        'missing_preference_cases': [o['id'] for o in eligible if o not in observed],
        'baseline_matches': sum(o['baseline_matches_preference'] for o in observed),
        'assisted_matches': sum(o['assisted_matches_preference'] for o in observed),
        'improved_cases': [o['id'] for o in observed if not o['baseline_matches_preference'] and o['assisted_matches_preference']],
        'worsened_cases': [o['id'] for o in observed if o['baseline_matches_preference'] and not o['assisted_matches_preference']],
        'preferred_surface_missing_top8': [o['id'] for o in observed if not o['target_in_model_top8']],
        'terminal_details': dict(Counter(o.get('final_detail', 'error') for o in observations)),
        'fallbacks': sum(o.get('final_phase') == 'base' and o.get('final_detail', '').endswith('fallback') for o in observations),
        'deadline_fallbacks': sum(o.get('final_detail') == 'deadline_fallback' for o in observations),
        'baseline_wall_ms': percentile_summary([o['baseline_wall_ms'] for o in observations if 'baseline_wall_ms' in o]),
        'terminal_wall_ms': percentile_summary([o['terminal_wall_ms'] for o in observations if 'terminal_wall_ms' in o]),
        'native_conversion_us': percentile_summary([o['native_timings']['conversion_us'] for o in observations if o.get('native_timings')]),
        'native_inclusive_terminal_us': percentile_summary([o['events'][-1]['elapsed_us'] for o in observations if o.get('structure_verified')]),
        'engine_terminal_us': percentile_summary([o['events'][-1]['order']['total_us'] for o in observations if o.get('structure_verified')]),
        'errors': [o['id'] for o in observations if not o.get('structure_verified')],
    }


class Pipeline:
    def __init__(self, budget_ms, output_dir, label, timeout=15.0, mozc_budget_ms=500):
        self.budget_ms = budget_ms
        self.timeout = timeout
        self.next_id = 0
        self.buffer = bytearray()
        self.events = []
        self.rss_samples = []
        self.rss_errors = []
        self.stop_sampling = threading.Event()
        self.sampler = None
        self.pids = []
        self.stderr_path = output_dir / f'resident-{label}-stderr.log'
        self.stderr = self.stderr_path.open('wb')
        self.argv = [str(ROOT / 'target/release/kaeru-ime'), 'pipeline',
                        '--mozc-worker', str(ROOT / '.experiments/mozc/bin/mozc_candidate_bridge'),
                        '--mozc-data', str(ROOT / '.experiments/mozc/bin/mozc.data'),
                        '--profile-root', str(ROOT / '.experiments/pipeline-eval-profiles'),
                        '--resident-worker', str(ROOT / '.experiments/resident_zenz/resident-zenz'),
                        '--model', str(ROOT / 'models/zenz-v3.2-xsmall-Q5_K_M.gguf'),
                        '--zenz-tokenizer-compat', '--budget-ms', str(budget_ms), '--mozc-budget-ms', str(mozc_budget_ms)]
        started = time.perf_counter()
        self.process = subprocess.Popen(self.argv, cwd=ROOT, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=self.stderr, start_new_session=True, bufsize=0)
        self.selector = selectors.DefaultSelector()
        self.selector.register(self.process.stdout, selectors.EVENT_READ)
        try:
            self.ready = self.read_event(timeout)
            self.startup_wall_ms = (time.perf_counter() - started) * 1000
            require(self.ready.get('event') == 'ready' and self.ready['pid'] == self.process.pid, 'Missing matching ready event')
            workers = self.ready['workers']
            self.pids = [self.process.pid, workers['mozc']['pid'], workers['model']['pid']]
            require(len(set(self.pids)) == 3 and all(isinstance(p, int) and p > 0 for p in self.pids), 'Invalid owned process IDs')
            for pid in self.pids[1:]:
                status = self.proc_status(pid)
                require(int(status['PPid']) == self.process.pid, 'Worker PID is not a child of this host')
            self.sample_rss()
            self.sampler = threading.Thread(target=self.sample_loop, daemon=True)
            self.sampler.start()
        except BaseException:
            self.close(force=True)
            raise

    def proc_status(self, pid):
        require(pid in self.pids, 'Refusing to inspect unowned process')
        return dict(line.split(':', 1) for line in Path(f'/proc/{pid}/status').read_text().splitlines() if ':' in line)

    def sample_rss(self):
        try:
            values = {str(pid): int(self.proc_status(pid)['VmRSS'].strip().split()[0]) for pid in self.pids}
            self.rss_samples.append({'monotonic_seconds': time.monotonic(), 'rss_kib_by_pid': values, 'aggregate_rss_kib': sum(values.values())})
        except (OSError, KeyError, ValueError) as error:
            self.rss_errors.append(type(error).__name__)

    def sample_loop(self):
        while not self.stop_sampling.wait(.010):
            self.sample_rss()

    def canaries_absent_from_argv(self, canaries):
        for pid in self.pids:
            raw = Path(f'/proc/{pid}/cmdline').read_bytes()
            require(all(c.encode() not in raw for c in canaries), 'Synthetic input found in process argv')
        return True

    def send(self, commands):
        if isinstance(commands, dict):
            commands = [commands]
        payload = ''.join(json.dumps(c, ensure_ascii=False, separators=(',', ':')) + '\n' for c in commands).encode()
        # Conversion bursts contain at most two requests; traffic tests also
        # send small batches of stats/rejected IDs, below the pipe capacity.
        require(len(payload) <= 16384, 'Oversized synthetic command batch')
        self.process.stdin.write(payload)
        self.process.stdin.flush()

    def read_event(self, timeout=None):
        deadline = time.monotonic() + (self.timeout if timeout is None else timeout)
        while True:
            if b'\n' in self.buffer:
                line, _, rest = self.buffer.partition(b'\n')
                require(len(line) <= MAX_EVENT_BYTES, 'Pipeline event exceeds output bound')
                self.buffer = bytearray(rest)
                event = json.loads(line)
                require(isinstance(event, dict), 'Pipeline event must be an object')
                self.events.append(event)
                return event
            require(len(self.buffer) <= MAX_EVENT_BYTES, 'Pipeline event exceeds output bound')
            remaining = deadline - time.monotonic()
            if remaining <= 0 or not self.selector.select(remaining):
                raise TimeoutError('Bounded wait for pipeline event expired')
            chunk = os.read(self.process.stdout.fileno(), 65536)
            if not chunk:
                raise RuntimeError(f'Pipeline stdout closed (exit={self.process.poll()})')
            self.buffer.extend(chunk)

    def quiet_events(self, seconds):
        found = []
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            try:
                found.append(self.read_event(deadline - time.monotonic()))
            except TimeoutError:
                break
        return found

    def command(self, case, **extra):
        self.next_id += 1
        return {'type': 'convert', 'request_id': self.next_id, 'reading': case['reading'],
                'context': case['context'], **extra}

    def conversion(self, case, **extra):
        command = self.command(case, **extra)
        started = time.perf_counter()
        self.send(command)
        events = [self.read_event()]
        baseline_wall_ms = (time.perf_counter() - started) * 1000
        if events[0].get('event') == 'error':
            raise AssertionError('Pipeline error: ' + events[0].get('detail', 'unknown'))
        if not events[0].get('terminal'):
            events.append(self.read_event())
        terminal_wall_ms = (time.perf_counter() - started) * 1000
        return command, events, baseline_wall_ms, terminal_wall_ms

    def stats(self):
        self.send({'type': 'stats'})
        event = self.read_event()
        require(event.get('event') == 'stats', 'Unexpected outstanding conversion while requesting idle statistics')
        return event

    def summary(self):
        stats = self.stats()
        initial = self.ready['workers']
        self.process_report = {'startup_wall_ms': self.startup_wall_ms, 'ready': self.ready, 'final_stats': stats,
                'model_pid_stable': stats['model']['pid'] == initial['model']['pid'],
                'mozc_pid_stable': stats['mozc']['pid'] == initial['mozc']['pid'],
                'rss_scope': 'sum of VmRSS for only this host and its two verified child PIDs; shared pages may be counted more than once; excludes Python harness',
                'rss_sample_interval_ms': 10, 'rss_sample_count': len(self.rss_samples),
                'rss_after_ready_kib': self.rss_samples[0] if self.rss_samples else None,
                'rss_peak_aggregate_kib': max((s['aggregate_rss_kib'] for s in self.rss_samples), default=None),
                'rss_errors': self.rss_errors, 'owned_pids': self.pids,
                'stderr_path': str(self.stderr_path.relative_to(ROOT))}
        return self.process_report

    def close(self, force=False):
        self.stop_sampling.set()
        if self.sampler:
            self.sampler.join(timeout=1)
        try:
            if self.process.poll() is None and not force:
                self.send({'type': 'shutdown'})
                require(self.read_event(3).get('event') == 'shutdown', 'Missing shutdown event')
                self.process.wait(timeout=3)
            elif self.process.poll() is None:
                raise TimeoutError('Forced cleanup')
        except (OSError, RuntimeError, AssertionError, TimeoutError, subprocess.TimeoutExpired):
            if self.process.poll() is None:
                os.killpg(self.process.pid, signal.SIGKILL)
                self.process.wait(timeout=3)
        finally:
            self.process.stdin.close()
            self.process.stdout.close()
            self.selector.close()
            self.stderr.close()
        cleanup = {'host_exit': self.process.returncode, 'all_owned_pids_gone': all(not Path(f'/proc/{p}').exists() for p in self.pids)}
        if hasattr(self, 'process_report'):
            self.process_report['cleanup'] = cleanup
        return cleanup


def observe(pipeline, case, **extra):
    observation = {**case, 'structure_verified': False}
    try:
        command, events, baseline_ms, terminal_ms = pipeline.conversion(case, **extra)
        observation.update(request_id=command['request_id'], events=events, baseline_wall_ms=baseline_ms, terminal_wall_ms=terminal_ms)
        native, final = verify_sequence(events, command['request_id'], case['reading'], extra.get('segment', 0))
        preferred = case.get('preferred_text')
        quality = preferred is not None and len(native['segments']) == 1
        known = list(dict.fromkeys(c['text'] for c in native['segments'][0]['candidates']))
        observation.update(structure_verified=True, segments=len(native['segments']), native_timings=native.get('timings'),
                           quality_comparison=quality, baseline_text=events[0]['full_text'], assisted_text=events[-1]['full_text'],
                           baseline_matches_preference=events[0]['full_text'] == preferred if quality else None,
                           assisted_matches_preference=events[-1]['full_text'] == preferred if quality else None,
                           target_in_model_top8=preferred in known[:8] if quality else None,
                           final_phase=final['phase'], final_detail=final['detail'])
    except Exception as error:
        observation['error'] = f'{type(error).__name__}: {error}'
    return observation


def run_cases(cases, budget, output_dir, label, mozc_budget_ms=500):
    pipeline = Pipeline(budget, output_dir, f'{label}-model{budget}-mozc{mozc_budget_ms}', mozc_budget_ms=mozc_budget_ms)
    try:
        observations = []
        for case in cases:
            item = observe(pipeline, case)
            observations.append(item)
            print(json.dumps({'suite': label, 'id': item['id'], 'verified': item['structure_verified'],
                              'detail': item.get('final_detail'), 'error': item.get('error')}, ensure_ascii=False), flush=True)
            if not item['structure_verified']:
                # The stream position is uncertain after a read timeout; do not
                # silently attribute later events to subsequent requests.
                for skipped in cases[len(observations):]:
                    observations.append({**skipped, 'structure_verified': False, 'error': 'Skipped after prior protocol failure'})
                break
        time.sleep(.150)  # allow bounded cooperative cancellation accounting to settle
        return {'budget_ms': budget, 'mozc_budget_ms': mozc_budget_ms, 'observations': observations, 'summary': summarize_observations(observations),
                'process': pipeline.summary()}
    finally:
        cleanup = pipeline.close()
        print(json.dumps({'suite': label, 'cleanup': cleanup}), flush=True)


def run_privacy_and_races(output_dir, budget_ms=500):
    label = 'privacy-races' if budget_ms == 500 else f'privacy-races-{budget_ms}ms'
    pipeline = Pipeline(budget_ms, output_dir, label)
    checks = {}
    try:
        for kind in ('password', 'pin', 'sensitive'):
            before = pipeline.stats()
            reading = f'KAERU_SYNTHETIC_{kind.upper()}_READING'
            context = f'KAERU_SYNTHETIC_{kind.upper()}_CONTEXT'
            command = pipeline.command({'reading': reading, 'context': context}, kind=kind)
            pipeline.send(command)
            event = pipeline.read_event()
            after = pipeline.stats()
            verify_suppressed(event, command['request_id'], [reading, context], before, after)
            pipeline.canaries_absent_from_argv([reading, context])
            checks[kind] = {'passed': True, 'event': event, 'before': before, 'after': after, 'argv_canaries_absent': True}
        before = pipeline.stats()
        item = observe(pipeline, {'id': 'private', 'reading': 'はし', 'context': 'KAERU_SYNTHETIC_PRIVATE_CONTEXT', 'preferred_text': None}, private=True)
        require(item['structure_verified'], 'Private native structure failed')
        after = pipeline.stats()
        require(after['mozc']['requests'] == before['mozc']['requests'] + 1, 'Private conversion did not use native worker')
        require(after['model'] == before['model'], 'Private conversion changed model counters or process state')
        require(item['final_detail'] == 'private_mode_model_and_history_disabled', 'Private scope was not honored')
        pipeline.canaries_absent_from_argv(['はし', 'KAERU_SYNTHETIC_PRIVATE_CONTEXT'])
        checks['private'] = {'passed': True, 'observation': item, 'before': before, 'after': after, 'argv_canaries_absent': True}

        first = pipeline.command({'reading': 'はし', 'context': LONG_CONTEXT})
        second = pipeline.command({'reading': 'かみ', 'context': '美容院で切る'})
        pipeline.send([first, second])
        burst = []
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            event = pipeline.read_event(deadline - time.monotonic())
            burst.append(event)
            require(event.get('event') == 'conversion', 'Burst conversion error')
            if event.get('request_id') == second['request_id'] and event.get('terminal'):
                break
        burst += pipeline.quiet_events(.150)
        verify_no_stale(burst, second['request_id'])
        verify_sequence([e for e in burst if e.get('request_id') == second['request_id']], second['request_id'], second['reading'])
        checks['supersede_burst'] = {'passed': True, 'events': burst, 'stats': pipeline.stats()}

        # Ensure cancellation is sent only after the real model accepted the job.
        before = pipeline.stats()
        command = pipeline.command({'reading': 'はし', 'context': LONG_CONTEXT + 'KAERU_CANCEL_CANARY'})
        pipeline.send(command)
        base = pipeline.read_event()
        require(base.get('request_id') == command['request_id'] and not base.get('terminal'), 'Cancellation baseline not pending')
        deadline = time.monotonic() + 2
        in_flight = None
        while time.monotonic() < deadline:
            in_flight = pipeline.stats()
            if in_flight['model']['requests'] > before['model']['requests']:
                break
            time.sleep(.001)
        require(in_flight['model']['requests'] > before['model']['requests'], 'Model never accepted cancellable request')
        pipeline.canaries_absent_from_argv(['はし', 'KAERU_CANCEL_CANARY', LONG_CONTEXT])
        pipeline.send({'type': 'cancel'})
        cancelled = pipeline.read_event()
        require(cancelled == {'event': 'cancelled', 'request_id': command['request_id']}, 'Cancel acknowledgment ID mismatch')
        late = pipeline.quiet_events(.200)
        require(not any(e.get('event') == 'conversion' for e in late), 'Conversion emitted after cancel acknowledgment')
        after = pipeline.stats()
        require(after['model']['cancelled'] > before['model']['cancelled'], 'No real cooperative cancellation counted')
        require(after['model']['pid'] == before['model']['pid'] and after['model']['restarted'] == before['model']['restarted'], 'Cancellation restarted model')
        checks['cancel_in_flight'] = {'passed': True, 'baseline': base, 'acknowledgment': cancelled, 'late_events': late,
                                    'before': before, 'after': after, 'argv_canaries_absent': True}
        recovery = observe(pipeline, {'id': 'after_cancel', 'reading': 'はし', 'context': '食卓で料理を食べるときに使う', 'preferred_text': '箸'})
        require(recovery['structure_verified'], 'Conversion after cancellation failed')
        checks['after_cancel'] = {'passed': True, 'observation': recovery}

        before = pipeline.stats()
        command = pipeline.command({'reading': 'はし', 'context': LONG_CONTEXT})
        started = time.perf_counter()
        pipeline.send(command)
        base = pipeline.read_event()
        require(base.get('request_id') == command['request_id'] and not base.get('terminal'), 'Traffic test baseline not pending')
        terminal = None
        terminal_wall_ms = None
        traffic = []
        deadline = time.monotonic() + 2
        batches = 0
        # Keep the bounded command queue busy with read-only stats and rejected
        # duplicate IDs. These commands must not starve engine deadline polling.
        while terminal is None and time.monotonic() < deadline:
            batch = [{'type': 'stats'}, command] * 4
            pipeline.send(batch)
            acknowledgments = 0
            while acknowledgments < len(batch):
                event = pipeline.read_event(max(.001, deadline - time.monotonic()))
                traffic.append(event)
                if event.get('event') == 'conversion':
                    require(terminal is None, 'Repeated terminal event during command traffic')
                    terminal = event
                    terminal_wall_ms = (time.perf_counter() - started) * 1000
                else:
                    require(event.get('event') == 'stats' or
                            (event.get('event') == 'error' and event.get('request_id') == command['request_id']
                             and event.get('detail') == 'request_id must increase and be nonzero'), 'Unexpected command traffic response')
                    acknowledgments += 1
            batches += 1
        require(terminal is not None, 'Stats/invalid commands starved terminal result')
        verify_sequence([base, terminal], command['request_id'], command['reading'])
        after = pipeline.stats()
        require(after['mozc']['requests'] == before['mozc']['requests'] + 1, 'Rejected IDs reached Mozc')
        require(after['model']['requests'] == before['model']['requests'] + 1, 'Rejected IDs reached model')
        checks['stats_and_invalid_ids_do_not_starve'] = {'passed': True, 'baseline': base, 'terminal': terminal,
            'terminal_wall_ms': terminal_wall_ms, 'command_batches': batches, 'commands_per_batch': 8,
            'rejected_id_responses': sum(e.get('event') == 'error' for e in traffic),
            'stats_responses': sum(e.get('event') == 'stats' for e in traffic), 'before': before, 'after': after}
        process = pipeline.summary()
        stdout = json.dumps(pipeline.events, ensure_ascii=False)
        pipeline.stderr.flush()
        stderr = pipeline.stderr_path.read_text(errors='replace')
        canaries = [f'KAERU_SYNTHETIC_{k.upper()}_{part}' for k in ('password', 'pin', 'sensitive') for part in ('READING', 'CONTEXT')]
        require(all(c not in stdout and c not in stderr for c in canaries), 'Sensitive canary leaked into output')
        checks['sensitive_output_no_echo'] = {'passed': True}
        return {'passed': True, 'checks': checks, 'process': process}
    except Exception as error:
        return {'passed': False, 'checks': checks, 'error': f'{type(error).__name__}: {error}', 'events': pipeline.events}
    finally:
        pipeline.close()


def run_short_deadline(output_dir):
    pipeline = Pipeline(1, output_dir, 'one-ms')
    try:
        before = pipeline.stats()
        cases = [{'id': f'timeout_{i}', 'reading': 'はし', 'context': LONG_CONTEXT, 'preferred_text': None} for i in range(3)]
        observations = []
        for case in cases:
            item = observe(pipeline, case)
            observations.append(item)
            require(item['structure_verified'] and item['final_phase'] == 'base' and item['final_detail'].endswith('fallback'), '1 ms request did not preserve native fallback')
            time.sleep(.150)
        after = pipeline.stats()
        require(after['model']['requests'] >= before['model']['requests'] + 3, 'Later requests did not reach resident model')
        require(after['model']['timed_out'] > before['model']['timed_out'], 'No actual model timeout observed')
        require(after['model']['pid'] == before['model']['pid'] and after['model']['restarted'] == before['model']['restarted'], '1 ms timeout discarded resident model')
        private = observe(pipeline, {'id': 'native_recovery', 'reading': 'かみ', 'context': '', 'preferred_text': None}, private=True)
        require(private['structure_verified'], 'Native conversion failed after model timeout')
        return {'passed': True, 'budget_ms': 1, 'observations': observations, 'native_recovery': private,
                'before': before, 'after': after, 'process': pipeline.summary(),
                'recovery_scope': 'same model PID accepts later framed requests after timeout; all use 1 ms and fall back. Successful inference after a raised budget is covered separately by the real Rust integration test, not this fixed-budget JSONL session.'}
    except Exception as error:
        return {'passed': False, 'budget_ms': 1, 'error': f'{type(error).__name__}: {error}', 'events': pipeline.events}
    finally:
        pipeline.close()



def run_memory_check(output_dir, cases):
    """Separate observation session; PSS reads do not affect timed benchmark runs."""
    pipeline = Pipeline(500, output_dir, 'memory-check')
    try:
        def snapshot(label):
            entries = {}
            for pid in pipeline.pids:
                # PIDs were verified at ready as this host and its two children.
                fields = {}
                for line in Path(f'/proc/{pid}/smaps_rollup').read_text().splitlines():
                    if ':' in line:
                        key, value = line.split(':', 1)
                        if key in ('Rss', 'Pss', 'Private_Clean', 'Private_Dirty', 'Shared_Clean', 'Shared_Dirty'):
                            fields[key + '_kib'] = int(value.strip().split()[0])
                entries[str(pid)] = fields
            return {'phase': label, 'per_pid': entries,
                    'aggregate_rss_kib': sum(v['Rss_kib'] for v in entries.values()),
                    'aggregate_pss_kib': sum(v['Pss_kib'] for v in entries.values())}
        loaded = snapshot('after_ready')
        observations = [observe(pipeline, case) for case in cases]
        require(all(o['structure_verified'] for o in observations), 'Memory session conversion failed')
        used = snapshot('after_20_conversions')
        return {'passed': True, 'scope': 'separate session; Linux smaps_rollup snapshots for only the owned host and two children; PSS apportions shared pages, RSS can double-count them; neither is a peak guarantee',
                'snapshots': [loaded, used], 'observations': observations, 'process': pipeline.summary()}
    finally:
        pipeline.close()


def run_native_timeout_recovery(output_dir):
    """Pause only our own native worker to exercise the real deadline/restart path."""
    pipeline = Pipeline(500, output_dir, 'native-timeout', mozc_budget_ms=30)
    result = {}
    restarted_pid = None
    try:
        # Stop RSS sampling before deliberately destroying its original PID set.
        pipeline.stop_sampling.set()
        pipeline.sampler.join(timeout=1)
        before = pipeline.stats()
        native_pid = before['mozc']['pid']
        require(native_pid in pipeline.pids[1:], 'Refusing to signal an unowned process')
        os.kill(native_pid, signal.SIGSTOP)
        command = pipeline.command({'reading': 'はし', 'context': '川を渡るために'})
        started = time.perf_counter()
        pipeline.send(command)
        error = pipeline.read_event(3)
        wall_ms = (time.perf_counter() - started) * 1000
        require(error.get('event') == 'error' and error.get('request_id') == command['request_id']
                and error.get('detail') == 'native_conversion_unavailable', 'Native timeout did not fail explicitly')
        require('native' not in error and 'order' not in error and 'full_text' not in error, 'Native timeout fabricated candidates')
        after_timeout = pipeline.stats()
        require(after_timeout['mozc']['pid'] is None, 'Timed-out native worker was retained')
        recovery = observe(pipeline, {'id': 'native_timeout_recovery', 'reading': 'はし', 'context': '食卓で料理を食べるときに使う', 'preferred_text': '箸'})
        require(recovery['structure_verified'], 'Native restart did not recover valid conversion')
        after = pipeline.stats()
        restarted_pid = after['mozc']['pid']
        require(restarted_pid and restarted_pid != native_pid and after['mozc']['restarts'] == before['mozc']['restarts'] + 1, 'Native worker restart not observed')
        require(after['model']['pid'] == before['model']['pid'], 'Native restart unexpectedly changed model PID')
        result.update(passed=True, fault_injection='SIGSTOP sent only to this evaluator-owned Mozc child; its pending request must hit the 30 ms native deadline, then the next request must start a fresh worker',
                      mozc_budget_ms=30, model_budget_ms=500, before=before, error=error, error_wall_ms=wall_ms,
                      after_timeout=after_timeout, recovery=recovery, after=after, process=pipeline.summary())
    except Exception as error:
        result.update(passed=False, error=f'{type(error).__name__}: {error}', events=pipeline.events)
    finally:
        result['cleanup'] = pipeline.close()
        result['restarted_worker_gone'] = restarted_pid is None or not Path(f'/proc/{restarted_pid}').exists()
    return result


def preserve_previous_report(output):
    """Preserve observations before replacement, including malformed old reports."""
    if not output.exists():
        return None
    stamp = datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%S%fZ')
    previous = output.with_name(f'{output.stem}-previous-{stamp}-{uuid.uuid4().hex[:8]}{output.suffix}')
    output.replace(previous)
    return previous


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', default='artifacts/resident-smoke-evaluation.json')
    parser.add_argument('--warm-requests', type=int, default=100)
    parser.add_argument('--quality-budget-ms', type=int, default=500)
    parser.add_argument('--warm-budget-ms', type=int, default=30)
    parser.add_argument('--privacy-budget-ms', type=int, default=500)
    parser.add_argument('--mozc-budget-ms', type=int, default=500)
    parser.add_argument('--only', choices=['all', 'quality', 'warm', 'privacy', 'timeout', 'memory', 'native-timeout'], default='all')
    args = parser.parse_args()
    require(1 <= args.warm_requests <= 10000, 'Warm request count must be 1..10000')
    data = load_fixture(ROOT / 'eval/mozc_smoke_cases.json')
    binary = ROOT / 'target/release/kaeru-ime'
    binary_identity = {'sha256': hashlib.sha256(binary.read_bytes()).hexdigest(),
                       'mtime_utc': datetime.fromtimestamp(binary.stat().st_mtime, timezone.utc).isoformat()}
    output = ROOT / args.output
    require(output.name.startswith('resident-'), 'Resident artifact filename must start resident-')
    output.parent.mkdir(parents=True, exist_ok=True)
    previous_output = preserve_previous_report(output)
    report = {'schema_version': 1, 'created_at_utc': datetime.now(timezone.utc).isoformat(),
              'suite_sha256': FIXTURE_SHA256, 'suite_note': data['purpose'], 'binary': binary_identity, 'previous_run_path': str(previous_output.relative_to(ROOT)) if previous_output else None,
              'native_budget_ms': args.mozc_budget_ms,
              'baseline_context_scope': 'standalone resident Mozc conversion uses reading only in isolated incognito profile, without prior left context/session history',
              'assisted_context_scope': 'same native candidates plus synthetic left context supplied only to zenz',
              'timing_scope': 'immediately before stdin write/flush to received JSONL baseline/terminal; resident host plus two local workers, not OS keystroke-to-display latency',
              'percentile_method': 'nearest rank; no failed case silently omitted from quality denominator',
              'warm_scope': '100 serial conversions after ready in one resident session, cycling the same fixed 20 cases five times; includes first-use inference/cache effects, no discarded warmup samples',
              'model_configuration': {'threads': 4, 'context': 2048, 'batch': 2048, 'microbatch': 128,
                                      'tokenizer': 'explicit experimental GPT-2 override compatibility mode', 'gpu_offload': False},
              'previous_cli_configuration': {'threads': 2, 'context': 512,
                                              'comparison_caveat': 'resident and old per-process CLI results differ in runtime configuration and process lifetime; not a controlled latency or quality ablation'},
              'not_claimed': ['representative quality accuracy', 'full ordinary-Mozc session comparison with equivalent context/history',
                              'production Mozc OS integration', 'full-sentence N-best rescoring', '1 ms successful inference recovery at raised budget in JSONL harness'],
              'suites': {}}
    for name in ('quality', 'warm', 'privacy', 'timeout', 'memory', 'native-timeout'):
        if args.only not in ('all', name):
            continue
        try:
            if name == 'quality':
                result = run_cases(data['cases'], args.quality_budget_ms, output.parent, name, args.mozc_budget_ms)
            elif name == 'warm':
                cases = [{**data['cases'][i % 20], 'id': f'warm_{i:03d}_{data["cases"][i % 20]["id"]}'} for i in range(args.warm_requests)]
                result = run_cases(cases, args.warm_budget_ms, output.parent, name, args.mozc_budget_ms)
            elif name == 'privacy':
                result = run_privacy_and_races(output.parent, args.privacy_budget_ms)
            elif name == 'timeout':
                result = run_short_deadline(output.parent)
            elif name == 'memory':
                result = run_memory_check(output.parent, data['cases'])
            else:
                result = run_native_timeout_recovery(output.parent)
            report['suites'][name] = result
        except Exception as error:
            report['suites'][name] = {'passed': False, 'error': f'{type(error).__name__}: {error}'}
        output.write_text(json.dumps(report, ensure_ascii=False, indent=2) + '\n')
    failed = [name for name, suite in report['suites'].items() if suite.get('passed') is False or suite.get('summary', {}).get('errors')]
    report['completed_at_utc'] = datetime.now(timezone.utc).isoformat()
    report['verification_passed'] = not failed
    report['failed_suites'] = failed
    output.write_text(json.dumps(report, ensure_ascii=False, indent=2) + '\n')
    print(json.dumps({'output': str(output.relative_to(ROOT)), 'verification_passed': not failed, 'failed_suites': failed}, ensure_ascii=False), flush=True)
    return 1 if failed else 0


if __name__ == '__main__':
    raise SystemExit(main())
