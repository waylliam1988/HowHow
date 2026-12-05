"""Real Edge checks of inline command approval and output, using isolated virtual projects."""

import json
import uuid
from playwright.sync_api import sync_playwright

from shell_acceptance import BASE, command, fixture


def open_page(browser, f, errors):
    context = browser.new_context(viewport={'width': 1440, 'height': 1000}, device_scale_factor=1, color_scheme='light')
    context.add_init_script(f"localStorage.setItem('howhow.last-session',{json.dumps(f.sid)})")
    page = context.new_page(); page.on('pageerror', lambda error: errors.append(str(error)))
    page.goto(f.client.url)
    page.wait_for_function("() => document.querySelector('#draft').contentEditable === 'true'")
    return context, page


def main():
    checks = []; errors = []
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch(channel='msedge', headless=True)
        f = fixture([(BASE, '.', 10), (BASE, '.', 10)])
        try:
            context, page = open_page(browser, f, errors)
            draft = page.locator('#draft'); draft.fill('已有草稿，继续打字。'); draft.focus()
            selection = page.evaluate("() => ({offset:getSelection().focusOffset,text:getSelection().focusNode?.textContent})")
            f.start()
            page.wait_for_selector('.approval-root:not([hidden])')
            record = command(f, kind='awaiting_approval')
            assert page.locator('#draft').evaluate('e=>document.activeElement===e')
            assert page.evaluate("() => ({offset:getSelection().focusOffset,text:getSelection().focusNode?.textContent})") == selection
            draft.press('Escape')
            assert f.client.call(f"/api/commands/{record['id']}")['state']['kind'] == 'awaiting_approval'
            checks.append({'check': '审批出现不抢输入焦点与选区；草稿内 Escape 不拒绝命令'})
            identity = str(uuid.uuid4())
            f.client.call(f'/api/runs/{f.run}/steering', {'client_message_id': identity, 'text': '审批期间撤回的补充'})
            page.get_by_role('button', name='撤回到草稿', exact=True).click()
            page.wait_for_function("() => document.querySelector('#draft').innerText.endsWith('审批期间撤回的补充')")
            assert draft.inner_text() == '已有草稿，继续打字。\n\n审批期间撤回的补充'
            page.reload()
            page.wait_for_selector('.approval-root:not([hidden])')
            assert draft.inner_text().endswith('审批期间撤回的补充')
            body = page.locator('.approval-body').first
            body.focus(); body.dispatch_event('compositionstart')
            body.dispatch_event('keydown', {'key': 'Enter', 'bubbles': True})
            body.dispatch_event('compositionend'); body.dispatch_event('keyup', {'key': 'Enter', 'bubbles': True})
            assert f.client.call(f"/api/commands/{record['id']}")['state']['kind'] == 'awaiting_approval'
            checks.append({'check': 'F5 保留待审批原文与草稿；IME Enter 不误批准；steering 可撤回'})
            page.get_by_role('button', name='本会话允许这条精确命令', exact=True).first.click()
            f.client.wait_finished(f.sid)
            page.wait_for_function("() => !document.querySelector('.approval-root:not([hidden])')")
            assert (f.project / 'runs.txt').read_text() == 'xx'
            assert f.client.snapshot(f.sid)['commands'][1]['permission_source'] == record['id']
            page.locator('[data-turn-process]').click()
            row = page.locator(".row-root[data-tool='run']").first
            row.locator('[data-disclosure-row]').click()
            page.wait_for_selector('[data-terminal-output]')
            assert '中文输出' in row.locator('[data-terminal]').inner_text()
            output = row.locator('[data-terminal-output]').inner_text()
            page.reload()
            page.wait_for_selector('.row-root[data-expanded] [data-terminal-output]')
            assert row.locator('[data-terminal-output]').inner_text() == output
            page.get_by_role('button', name='撤销本会话精确许可', exact=True).first.click()
            page.wait_for_function("() => ![...document.querySelectorAll('button')].some(e=>e.textContent==='撤销本会话精确许可'&&!e.hidden)")
            assert not f.client.snapshot(f.sid)['permissions']
            checks.append({'check': '精确命令复用许可只审批一次；原位撤销；输出与展开详情 F5 相同'})
            context.close()
        finally:
            f.close()

        f = fixture([(BASE, '.', 10)])
        try:
            context, page = open_page(browser, f, errors)
            f.start(); page.wait_for_selector('.approval-root:not([hidden])')
            calls = []
            def lose_response(route):
                calls.append(route.request.url); route.fetch(); route.abort()
            page.route('**/api/commands/*/decision', lose_response)
            page.get_by_role('button', name='本次允许', exact=True).click()
            f.client.wait_finished(f.sid)
            page.wait_for_function("() => !document.querySelector('.approval-root:not([hidden])')")
            assert len(calls) == 1
            assert (f.project / 'runs.txt').read_text() == 'x'
            checks.append({'check': '审批响应丢失后查询原记录，不自动重发批准或重跑命令'})
            context.close()
        finally:
            f.close()

        f = fixture([(BASE, '.', 10)])
        try:
            context, page = open_page(browser, f, errors)
            f.start(); page.wait_for_selector('.approval-root:not([hidden])')
            page.locator('.approval-body').focus(); page.locator('.approval-body').press('Escape')
            final = f.client.wait_finished(f.sid)
            assert final['commands'][0]['state']['outcome']['kind'] == 'denied'
            assert not (f.project / 'runs.txt').exists()
            checks.append({'check': '审批详情内 Escape 拒绝，命令从未执行'})
            context.close()
        finally:
            f.close()
        f = fixture([('Start-Sleep -Seconds 30', '.', 60)])
        try:
            context, page = open_page(browser, f, errors)
            f.start(); page.wait_for_selector('.approval-root:not([hidden])')
            page.get_by_role('button', name='本次允许', exact=True).click()
            command(f, kind='running')
            draft = page.locator('#draft'); draft.fill('停止后保留的草稿'); draft.focus()
            assert page.locator('.input-primary:visible').count() == 1
            identity = str(uuid.uuid4())
            f.client.call(f'/api/runs/{f.run}/steering', {'client_message_id': identity, 'text': '尚未带入的原文'})
            draft.press('Escape'); page.wait_for_timeout(550); draft.press('Escape')
            assert f.client.snapshot(f.sid)['commands'][0]['state']['kind'] == 'running'
            draft.dispatch_event('keydown', {'key': 'Escape', 'repeat': True, 'bubbles': True})
            draft.press('Escape')
            assert f.client.snapshot(f.sid)['commands'][0]['state']['kind'] == 'running'
            draft.press('Escape')
            final = f.client.wait_finished(f.sid)
            assert final['commands'][0]['state']['outcome']['kind'] == 'cancelled'
            assert next(m for m in final['messages'] if m['id'] == identity)['delivery']['kind'] == 'not_sent'
            assert draft.inner_text() == '停止后保留的草稿'
            checks.append({'check': '原版 Esc Esc 停止：过期和重复按键重置序列；非空草稿/NotSent 原文保留'})
            context.close()
        finally:
            f.close()
        browser.close()
    assert not errors, errors
    evidence = {'outcome': 'passed', 'checks': checks, 'errors': errors}
    print(json.dumps(evidence, ensure_ascii=False, indent=2))


if __name__ == '__main__':
    main()
