"""Optional real-browser regression on a normal local machine.

Not executed in the restricted development environment. Install Playwright and
its Chromium browser from their official distribution before running this file.
The harness uses a clearly labelled sample engine, not actual Mozc or AI.
"""
import json
import subprocess
from pathlib import Path
from playwright.sync_api import sync_playwright, expect
ROOT = Path(__file__).resolve().parents[1]
ART = ROOT / 'artifacts'
PORT = 18879
BASE = f'http://127.0.0.1:{PORT}'
report = {'checks': [], 'console_errors': [], 'network_external': [], 'passed': False}
server = subprocess.Popen([str(ROOT / 'target/release/kaeru-ime'), 'serve', '--demo-rules', '--port', str(PORT)], stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
try:
    while True:
        line = server.stderr.readline()
        if not line:
            raise RuntimeError('server exited before readiness')
        if b'Local prototype:' in line:
            break
    with sync_playwright() as p:
        browser = p.chromium.launch(headless=True)
        page = browser.new_page(viewport={'width': 1280, 'height': 1050})
        page.on('pageerror', lambda error: report['console_errors'].append(str(error)))
        page.on('request', lambda request: report['network_external'].append(request.url) if not request.url.startswith(BASE + '/') else None)
        page.goto(BASE + '/')
        expect(page.locator('#phase')).to_have_text('入力待ち')
        page.locator('#context').fill('ご飯を食べる')
        page.locator('#reading').press_sequentially('hashi')
        expect(page.locator('#reading')).to_have_value('はし')
        page.locator('#reading').press('Space')
        expect(page.locator('#phase')).to_have_text('文脈ルール適用')
        expect(page.locator('.candidate').first).to_contain_text('箸')
        page.screenshot(path=str(ART / 'interaction-desktop.png'), full_page=True)
        page.locator('#reading').press('Enter')
        expect(page.locator('#result')).to_have_value('箸')
        expect(page.locator('#reading')).to_have_value('')
        page.locator('#reading').press_sequentially('hashi')
        page.locator('#reading').press('Space')
        expect(page.locator('#phase')).to_have_text('文脈ルール適用')
        page.locator('#reading').press('ArrowDown')
        selected = page.locator('.candidate.selected span').inner_text()
        page.locator('#reading').press('Enter')
        expect(page.locator('#result')).to_have_value('箸' + selected)
        report['checks'].append('roman typing, rule-labelled conversion, keyboard candidate selection and append')
        page.locator('#reading').press_sequentially('ame')
        page.locator('#reading').press('Space')
        expect(page.locator('.candidate').first).to_be_visible()
        page.locator('#reading').press('Escape')
        expect(page.locator('#reading')).to_have_value('あめ')
        expect(page.locator('.candidate')).to_have_count(0)
        report['checks'].append('Escape preserves reading')
        page.locator('#sensitive').check()
        expect(page.locator('#reading')).to_be_disabled()
        expect(page.locator('#result')).to_have_value('')
        expect(page.locator('.candidate')).to_have_count(0)
        page.locator('#sensitive').uncheck()
        page.locator('[data-reading="きょうははれ"]').click()
        expect(page.locator('.candidate').first).to_be_visible()
        expect(page.locator('#segment-bar')).to_be_visible()
        expect(page.locator('.segment-pill')).to_have_count(2)
        expect(page.locator('#pager')).to_be_hidden()
        page.locator('#reading').press('ArrowRight')
        expect(page.locator('#phase')).to_have_text('文節調整中')
        page.locator('#shrink-segment').click()
        expect(page.locator('#phase')).to_have_text('文節調整中')
        report['checks'].append('sensitive clear, resume, preset, multi-segment bar and boundary resize')
        for width in (390, 760):
            page.set_viewport_size({'width': width, 'height': 844})
            page.screenshot(path=str(ART / f'interaction-{width}px.png'), full_page=True)
            assert not page.evaluate('document.documentElement.scrollWidth > window.innerWidth')
        report['checks'].append('390px and 760px without horizontal overflow; screenshots need human visual review')
        mozc_bin = ROOT / '.experiments/mozc/bin/mozc_candidate_bridge'
        mozc_data = ROOT / '.experiments/mozc/bin/mozc.data'
        zenz_bin = ROOT / '.experiments/resident_zenz/resident-zenz'
        zenz_model = ROOT / 'models/zenz-v3.2-xsmall-Q5_K_M.gguf'
        if mozc_bin.is_file() and mozc_data.is_file() and zenz_bin.is_file() and zenz_model.is_file():
            native_port = PORT + 1
            native_base = f'http://127.0.0.1:{native_port}'
            native_server = subprocess.Popen([
                str(ROOT / 'target/release/kaeru-ime'), 'serve',
                '--port', str(native_port),
                '--mozc-worker', str(mozc_bin),
                '--mozc-data', str(mozc_data),
                '--resident-worker', str(zenz_bin),
                '--model', str(zenz_model),
                '--zenz-tokenizer-compat',
                '--budget-ms', '500',
                '--mozc-budget-ms', '500',
            ], stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
            try:
                while True:
                    line = native_server.stderr.readline()
                    if not line:
                        raise RuntimeError('native server exited before readiness')
                    if b'Local prototype:' in line:
                        break
                native_page = browser.new_page(viewport={'width': 1280, 'height': 1050})
                native_page.on('pageerror', lambda error: report['console_errors'].append(str(error)))
                native_page.on('request', lambda request: report['network_external'].append(request.url) if not request.url.startswith(native_base + '/') else None)
                native_page.goto(native_base + '/')
                expect(native_page.locator('#phase')).to_have_text('入力待ち')
                expect(native_page.locator('#engine-description')).to_have_text('Mozc 日本語変換')
                expect(native_page.locator('#model-title')).to_have_text('ローカル AI 補助')
                native_page.locator('#context').fill('美容院で切る')
                native_page.locator('#reading').press_sequentially('kami')
                expect(native_page.locator('#reading')).to_have_value('かみ')
                native_page.locator('#reading').press('Space')
                expect(native_page.locator('#phase')).to_have_text('AI 補助を反映')
                expect(native_page.locator('.candidate').first).to_contain_text('髪')
                native_page.screenshot(path=str(ART / 'interaction-native-ai-desktop.png'), full_page=True)
                native_page.locator('#reading').press('Enter')
                expect(native_page.locator('#result')).to_have_value('髪')
                native_page.locator('[data-reading="きょうははれ"]').click()
                expect(native_page.locator('#segment-bar')).to_be_visible()
                expect(native_page.locator('#pager')).to_be_visible()
                native_page.locator('#next-page').click()
                expect(native_page.locator('#page-info')).to_contain_text('2 /')
                native_page.locator('#prev-page').click()
                expect(native_page.locator('#page-info')).to_contain_text('1 /')
                native_page.locator('#reading').press('ArrowRight')
                expect(native_page.locator('#phase')).to_have_text('文節調整中')
                native_page.screenshot(path=str(ART / 'interaction-native-segments-desktop.png'), full_page=True)
                report['checks'].append('real Chromium + actual resident Mozc + actual resident zenz promotes 髪, paginates >8 candidates, and edits multi-segment conversion')
            finally:
                native_server.terminate()
                native_server.wait(timeout=5)
        assert not report['console_errors'] and not report['network_external']
        browser.close()
        report['passed'] = True
finally:
    server.terminate()
    server.wait(timeout=5)
    (ART / 'browser-interaction-qa.json').write_text(json.dumps(report, ensure_ascii=False, indent=2))
print(json.dumps(report, ensure_ascii=False, indent=2))
