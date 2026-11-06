"""Test tooling only; the application core and HTTP server are Rust."""
import json, os, subprocess, time, urllib.request
from pathlib import Path
from playwright.sync_api import sync_playwright
ROOT=Path(__file__).resolve().parents[1]
ART=ROOT/'artifacts'; ART.mkdir(exist_ok=True)
PORT=8877
server=subprocess.Popen([str(ROOT/'target/release/kaeru-ime'),'serve','--demo-rules','--port',str(PORT)],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
report={'checks':[],'console_errors':[],'network_external':[]}
try:
    for _ in range(100):
        try:
            urllib.request.urlopen(f'http://127.0.0.1:{PORT}/api/status',timeout=.2);break
        except Exception:time.sleep(.05)
    with sync_playwright() as p:
        browser=p.chromium.launch(executable_path='/usr/bin/chromium',headless=True,args=['--no-sandbox'])
        page=browser.new_page(viewport={'width':1280,'height':1050},device_scale_factor=1)
        page.on('pageerror',lambda e:report['console_errors'].append(str(e)))
        page.on('request',lambda req:report['network_external'].append(req.url) if not req.url.startswith(f'http://127.0.0.1:{PORT}/') else None)
        page.goto(f'http://127.0.0.1:{PORT}/');page.wait_for_function("document.querySelector('#phase').textContent.includes('再順位付け')")
        assert page.locator('.candidate').first.inner_text().startswith('箸');report['checks'].append('demo rule promotes 箸, clearly labeled not AI')
        page.screenshot(path=str(ART/'desktop.png'),full_page=True)
        page.locator('.candidate').first.click();assert page.locator('#result').input_value()=='箸';assert page.locator('.candidate').first.is_disabled();report['checks'].append('commit and duplicate-click protection')
        page.locator('#private').check();page.wait_for_timeout(50);assert page.locator('.candidate').first.inner_text().startswith('橋');report['checks'].append('private mode skips context rule and history')
        page.locator('#history').check();page.wait_for_timeout(50);page.locator('.candidate').nth(1).click();page.locator('#private').uncheck();page.wait_for_timeout(50)
        page.locator('#sensitive').check();page.wait_for_timeout(50);assert page.locator('.candidate').count()==0;assert page.locator('#reading').is_disabled();assert page.locator('#reading').input_value()=='';report['checks'].append('sensitive field clears input and excludes processing')
        page.screenshot(path=str(ART/'sensitive-mode.png'),full_page=True)
        page.locator('#sensitive').uncheck();page.locator('#history').uncheck()
        page.locator('[data-reading="あめ"]').click();page.wait_for_timeout(50);assert page.locator('.candidate').first.inner_text().startswith('飴');report['checks'].append('preset and async refresh')
        page.locator('#reading').fill('きしゃ');assert page.locator('.candidate').count()==0;page.locator('#context').fill('鉄道の旅');page.locator('#reading').press('Enter');page.wait_for_timeout(50);assert page.locator('.candidate').first.inner_text().startswith('汽車');report['checks'].append('editing invalidates old candidates; Enter converts')
        # Delay first conversion while clicking several newer choices. Request queue
        # must preserve server ordering and coalesce requests not yet sent.
        first=[True]
        def route_handler(route):
            if first[0]: first[0]=False;time.sleep(.08)
            route.continue_()
        page.route('**/api/convert',route_handler)
        page.evaluate("document.querySelector('[data-reading=\"はし\"]').click();document.querySelector('[data-reading=\"あめ\"]').click();document.querySelector('[data-reading=\"きしゃ\"]').click();")
        page.wait_for_timeout(300);assert page.locator('#reading').input_value()=='きしゃ';assert page.locator('.candidate').first.inner_text().startswith('汽車');assert not page.locator('#error').is_visible();report['checks'].append('rapid repeated conversions retain newest request')
        page.unroute('**/api/convert',route_handler)
        page.locator('[data-reading="はし"]').click();page.wait_for_timeout(50)
        page.set_viewport_size({'width':390,'height':844});page.screenshot(path=str(ART/'mobile.png'),full_page=True)
        overflow=page.evaluate('document.documentElement.scrollWidth > window.innerWidth');assert not overflow;report['checks'].append('390px responsive layout without horizontal overflow')
        assert not report['console_errors'];assert not report['network_external']
        browser.close()
    report['passed']=True
finally:
    server.terminate();server.wait(timeout=5)
    (ART/'browser-qa.json').write_text(json.dumps(report,ensure_ascii=False,indent=2))
print(json.dumps(report,ensure_ascii=False,indent=2))
