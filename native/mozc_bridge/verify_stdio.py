#!/usr/bin/env python3
"""Synthetic-only framing, scope and sequential isolation checks against real Mozc."""
import hashlib
import json
import pathlib
import struct
import subprocess
import tempfile

ROOT = pathlib.Path(__file__).resolve().parents[2]
WORK = ROOT / '.experiments/mozc'

def packet(request_id=1, reading='はし', limit=16, scope=0, version=1, kind=1, reserved=0):
    body = struct.pack('<BBHQ', version, kind, reserved, request_id)
    if kind == 1:
        body += struct.pack('<II', limit, scope) + (reading.encode() if isinstance(reading, str) else reading)
    return struct.pack('<I', len(body)) + body

def response(pipe):
    header = pipe.read(4)
    assert len(header) == 4, header
    length, = struct.unpack('<I', header)
    assert 24 <= length <= 512 * 1024
    body = pipe.read(length)
    assert len(body) == length
    version, kind, reserved, rid, status, micros = struct.unpack('<BBHQIQ', body[:24])
    assert (version, kind, reserved) == (1, 128, 0)
    return rid, status, micros, body[24:].decode()

class Worker:
    def __enter__(self):
        self.profile = tempfile.TemporaryDirectory(prefix='verify-stdio-', dir=WORK)
        self.p = subprocess.Popen([str(WORK/'bin/mozc_candidate_bridge'), '--stdio', str(WORK/'bin/mozc.data'), self.profile.name], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        assert response(self.p.stdout)[0:2] == (0, 0)
        self.before = self.snapshot()
        return self
    def snapshot(self):
        return {str(p.relative_to(self.profile.name)): hashlib.sha256(p.read_bytes()).hexdigest() for p in pathlib.Path(self.profile.name).rglob('*') if p.is_file()}
    def send(self, data):
        self.p.stdin.write(data)
        self.p.stdin.flush()
        return response(self.p.stdout)
    def __exit__(self, *unused):
        if not self.p.stdin.closed:
            self.p.stdin.close()
        self.p.wait(timeout=10)
        stderr = self.p.stderr.read()
        assert not stderr, stderr
        self.after = self.snapshot()
        self.profile.cleanup()

def run():
    checks = []
    with Worker() as w:
        first = json.loads(w.send(packet(42))[3])
        for rid, reading in enumerate(['かみ', 'きょうはいいてんきです', 'はしをわたる'], 100):
            r = w.send(packet(rid, reading))
            assert r[:2] == (rid, 0)
            result = json.loads(r[3])
            assert result['reading'] == reading
            assert ''.join(s['reading'] for s in result['segments']) == reading
            for i, s in enumerate(result['segments']):
                assert s['index'] == i
                assert [c['index'] for c in s['candidates']] == list(range(len(s['candidates'])))
        maximum_id_response = w.send(packet(2**64-1))
        assert maximum_id_response[:2] == (2**64-1, 0)
        repeated = json.loads(maximum_id_response[3])
        assert first['segments'] == repeated['segments']
        assert first['timings']['initialization_us'] == repeated['timings']['initialization_us']
        checks += ['request_id_u64', 'unchanged_schema', 'sequential_isolation', 'resident_initialization']
        cases = [dict(version=2), dict(reserved=1), dict(kind=2), dict(kind=99), dict(limit=0), dict(limit=65), dict(scope=2), dict(scope=0xffffffff), dict(reading=''), dict(reading=b'\xff'), dict(reading='あ'*129), dict(reading='あ'*180)]
        for case in cases:
            assert w.send(packet(9, **case))[:2] == (9, 1)
        for invalid in [b'\x80', b'\xc0\xaf', b'\xe0\x80\xaf', b'\xed\xa0\x80', b'\xf0\x80\x80\xaf', b'\xf4\x90\x80\x80', b'\xf5\x80\x80\x80', b'\xe3\x81', b'\xe3AI', '\x00', '\n', '\t', '\x7f', '\x85', '\x9f']:
            assert w.send(packet(30, reading=invalid))[:2] == (30, 1), repr(invalid)
        for reading in ['にほんごAI', 'カタカナ', 'にほんご、AI。', 'a', 'café', 'すし🍣']:
            r = w.send(packet(31, reading=reading))
            assert r[:2] == (31, 0), (reading, r)
            assert json.loads(r[3])['reading'] == reading
        checks += ['mixed_japanese_latin_katakana_punctuation', 'strict_utf8_and_c0_c1_controls']
        assert w.send(struct.pack('<I', 0))[:2] == (0, 1)
        assert w.send(packet(10, scope=1))[:2] == (10, 0)
        assert w.send(packet(11, reading='あ'*128))[:2] == (11, 0)
        # Two frames in one pipe write remain separate and ordered.
        w.p.stdin.write(packet(20, 'かみ') + packet(21, 'はし'))
        w.p.stdin.flush()
        assert response(w.p.stdout)[:2] == (20, 0)
        assert response(w.p.stdout)[:2] == (21, 0)
        assert w.send(struct.pack('<I', 4096) + bytes(4096))[:2] == (0, 1)
        assert w.send(packet(22))[:2] == (22, 0)
        checks += ['pipelined_order', 'bounded_max_frame_recovery']
        assert w.send(packet(12, kind=3))[:2] == (12, 0)
        checks += ['invalid_version_reserved_kind_limit_scope_utf8_chars', 'empty_frame', 'private_scope', 'max_128_chars', 'shutdown']
    assert w.before == w.after, (w.before, w.after)
    checks.append('profile_files_unchanged_after_requests_and_exit')
    for malformed in [b'\x01\x00', struct.pack('<I', 4097), struct.pack('<I', 50)+b'abc']:
        with Worker() as w:
            w.p.stdin.write(malformed)
            w.p.stdin.close()
            assert response(w.p.stdout)[:2] == (0, 1)
        assert w.p.returncode == 5
    checks += ['truncated_header', 'oversize_frame', 'truncated_body']
    with Worker() as w:
        pass
    assert w.p.returncode == 0
    checks.append('clean_eof')
    print(json.dumps({'passed': checks}, indent=2))

if __name__ == '__main__':
    run()
