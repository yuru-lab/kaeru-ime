#!/usr/bin/env python3
"""Run real converter snapshots; validate structural contract, not model accuracy."""
import json
import pathlib
from verify_stdio import Worker, packet

root = pathlib.Path(__file__).resolve().parents[2]
out = root / '.experiments/mozc/snapshots'
out.mkdir(parents=True, exist_ok=True)
readings = ['はし', 'はしをわたる', 'きょうはいいてんきです', 'わたしはすしをたべます', 'かみ', 'きしゃのきしゃがきしゃできしゃした']
summary = []
for number, reading in enumerate(readings):
    with Worker() as worker:
        response = worker.send(packet(number + 1, reading))
        assert response[1] == 0
        data = json.loads(response[3])
    assert data['format_version'] == 1 and data['backend'] == 'mozc_converter'
    assert data['reading'] == reading
    assert data['segments']
    assert ''.join(s['reading'] for s in data['segments']) == reading
    for i, segment in enumerate(data['segments']):
        assert segment['index'] == i
        assert 0 < len(segment['candidates']) <= min(16, segment['total_candidates'])
        assert [c['index'] for c in segment['candidates']] == list(range(len(segment['candidates'])))
        assert all(isinstance(c['cost'], int) and c['text'] for c in segment['candidates'])
    (out / f'{number:02}.json').write_text(json.dumps(data, ensure_ascii=False, indent=2) + '\n')
    (out / f'{number:02}.stderr').write_text('')
    summary.append({'reading': reading, 'segment_readings': [s['reading'] for s in data['segments']], 'top': ''.join(s['candidates'][0]['text'] for s in data['segments'])})
(out / 'summary.json').write_text(json.dumps(summary, ensure_ascii=False, indent=2) + '\n')
print(json.dumps(summary, ensure_ascii=False, indent=2))
