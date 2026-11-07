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
        report['checks'].append('sensitive clear, resume, preset')
        for width in (390, 760):
            page.set_viewport_size({'width': width, 'height': 844})
            page.screenshot(path=str(ART / f'interaction-{width}px.png'), full_page=True)
            assert not page.evaluate('document.documentElement.scrollWidth > window.innerWidth')
        report['checks'].append('390px and 760px without horizontal overflow; screenshots need human visual review')
        assert not report['console_errors'] and not report['network_external']
        browser.close()
        report['passed'] = True
finally:
    server.terminate()
    server.wait(timeout=5)
    (ART / 'browser-interaction-qa.json').write_text(json.dumps(report, ensure_ascii=False, indent=2))
print(json.dumps(report, ensure_ascii=False, indent=2))
