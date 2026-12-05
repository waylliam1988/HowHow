"""Actual Edge interaction checks; all file/command work stays in disposable fixtures."""

import json
from playwright.sync_api import sync_playwright

from mutation_acceptance import MutationFixture
from shell_acceptance import fixture, command, decide


def drag(page, selector, delta):
    rect = page.locator(selector).bounding_box()
    x = rect['x'] + 4
    page.mouse.move(x, 400); page.mouse.down()
    assert page.locator(selector).get_attribute('data-dragging') is not None
    page.mouse.move(x + delta, 400); page.mouse.up()


def wait_width(page, selector, expected):
    page.wait_for_function('([selector,width])=>Math.abs(document.querySelector(selector).getBoundingClientRect().width-width)<1', arg=[selector, expected])


def open_page(browser, f, width=1440, reduced='reduce'):
    context = browser.new_context(viewport={'width': width, 'height': 1000}, reduced_motion=reduced)
    context.add_init_script(f"localStorage.setItem('howhow.last-session',{json.dumps(f.sid)})")
    page = context.new_page(); errors = []; page.on('pageerror', lambda e: errors.append(str(e)))
    page.goto(f.client.url); page.wait_for_function("() => document.querySelector('#draft').contentEditable==='true'")
    return context, page, errors


def main():
    checks = []
    with sync_playwright() as p:
        browser = p.chromium.launch(channel='msedge', headless=True)
        f = MutationFixture('cycle')
        try:
            f.start(); assert f.at_final.wait(15); f.release.set(); f.client.wait_finished(f.sid)
            context, page, errors = open_page(browser, f)
            wait_width(page, '#history-column', 280)
            draft = page.locator('#draft'); draft.fill('已有草稿\n保持选区')
            drag(page, '#sidebar-resize', 1000); wait_width(page, '#history-column', 420)
            drag(page, '#sidebar-resize', -1000); wait_width(page, '#history-column', 264)
            page.locator('#collapse-history').click(); wait_width(page, '#history-column', 56)
            assert page.locator('#sessions').is_hidden()
            page.locator('#collapse-history').click(); wait_width(page, '#history-column', 280)
            assert draft.inner_text() == '已有草稿\n保持选区'
            checks.append('左栏默认 280、拖拽 264–420、56px 收起、重新展开回默认宽；草稿保留')

            page.locator('[data-turn-process]').click()
            tool = page.locator('.row-root[data-tool="edit"]').first
            tool.locator('[data-disclosure-row]').click(); tool.get_by_role('button', name='查看详情').click()
            page.wait_for_selector('.tool-inspection')
            width = page.locator('#rightbar').bounding_box()['width']; assert abs(width - 648) < 1
            page.locator('.dock-addTab').click()
            page.get_by_role('button', name='文件改动', exact=True).click(); page.wait_for_selector('#changes-body [data-diff]')
            assert page.locator('#rightbar-tabs [role="tab"]').count() == 2
            current = page.locator('#rightbar-tabs [role="tab"][aria-selected="true"]'); current.focus(); current.press('Home')
            assert page.locator('#rightbar-tabs [aria-selected="true"]').get_attribute('data-dock-kind') == 'changes', 'arrow navigation must not activate'
            page.keyboard.press('Enter'); page.wait_for_selector('.tool-inspection')
            page.locator('[data-dock-kind="changes"]').click()
            drag(page, '#rightbar-resize', 1000); assert page.locator('#center-column').bounding_box()['width'] >= 400
            wait_width(page, '#rightbar', 300)
            drag(page, '#rightbar-resize', -120); wait_width(page, '#rightbar', 420)
            page.locator('#rightbar-mode').click(); wait_width(page, '#rightbar', 1441)
            assert page.locator('#rightbar-resize').is_hidden()
            assert page.locator('#center-column').bounding_box()['width'] >= 400
            page.locator('#rightbar-mode').click(); wait_width(page, '#rightbar', 420)
            checks.append('右栏首开 45%、拖拽最小 300、保护聊天 400；原版标签键盘手动激活与全屏切换')

            page.reload(); page.wait_for_selector('#changes-body [data-diff]')
            assert page.locator('#rightbar-tabs [role="tab"]').count() == 2
            assert page.locator('[data-dock-kind="changes"]').get_attribute('aria-selected') == 'true'
            assert page.locator('#undo-run').is_enabled()
            assert draft.inner_text() == '已有草稿\n保持选区'
            page.locator('#rightbar-collapse').click()
            assert page.locator('#rightbar-open').evaluate('e=>e===document.activeElement')
            assert page.locator('#rightbar [data-dock-pane]').get_attribute('inert') is not None
            page.locator('#rightbar-open').click(); page.wait_for_selector('#changes-body [data-diff]')
            assert page.locator('#rightbar-tabs [role="tab"]').count() == 2
            checks.append('统一右栏 F5 恢复标签/选中项和 diff，收起保留内容并返回打开按钮；草稿不丢')

            view = page.locator('.right-view:visible')
            assert view.evaluate('e=>e.scrollHeight>e.clientHeight')
            view.evaluate('e=>e.scrollTop=180')
            page.wait_for_function("id=>JSON.parse(localStorage.getItem('howhow.rightbar.'+id)).tabs.find(t=>t.kind==='changes').scrollTop===180", arg=f.sid)
            page.locator('#new-chat').click()
            page.wait_for_function("() => document.querySelector('#title').textContent==='新对话'")
            assert page.locator('#rightbar-open').is_visible()
            page.locator('#rightbar-open').click()
            assert page.locator('#rightbar-tabs [role="tab"]').count() == 1
            page.locator(f'[data-session-id="{f.sid}"]').click()
            page.wait_for_selector('#changes-body [data-diff]')
            page.wait_for_function("() => [...document.querySelectorAll('.right-view')].some(e=>e.checkVisibility()&&e.scrollTop===180)")
            assert page.locator('#rightbar-tabs [role="tab"]').count() == 2
            page.reload(); page.wait_for_selector('#changes-body [data-diff]')
            page.wait_for_function("() => [...document.querySelectorAll('.right-view')].some(e=>e.checkVisibility()&&e.scrollTop===180)")
            page.locator('[data-dock-kind="tool"]').click()
            page.locator('[data-dock-kind="tool"]').press('Delete')
            assert page.locator('[data-dock-kind="changes"]').get_attribute('aria-selected') == 'true'
            checks.append('右栏标签/滚动按会话隔离，切回和 F5 恢复阅读位置；关闭标签回到相邻项')

            page.locator('#rightbar-collapse').click()
            page.set_viewport_size({'width': 1000, 'height': 1000}); wait_width(page, '#history-column', 56)
            page.locator('#collapse-history').click(); wait_width(page, '#history-column', 280)
            page.locator('#rightbar-open').click(); wait_width(page, '#history-column', 56)
            page.locator('#rightbar-collapse').click()
            page.set_viewport_size({'width': 700, 'height': 1000})
            page.wait_for_selector('#leading-seat:not([hidden])')
            original_chat_width = page.locator('#center-column').bounding_box()['width']
            page.locator('#toggle-history').click()
            assert page.locator('#history').get_attribute('aria-modal') == 'true'
            assert page.locator('#collapse-history').evaluate('e=>e===document.activeElement')
            assert page.locator('#center-column').get_attribute('inert') is not None
            assert page.locator('#center-column').bounding_box()['width'] == original_chat_width
            page.keyboard.press('Shift+Tab')
            assert page.locator('#history').evaluate('e=>e.contains(document.activeElement)')
            # Focusing a row reveals its management actions, which also belong to the drawer.
            for _ in range(12):
                page.keyboard.press('Tab')
                assert page.locator('#history').evaluate('e=>e.contains(document.activeElement)')
                if page.locator('#collapse-history').evaluate('e=>e===document.activeElement'): break
            else: raise AssertionError('drawer focus never wrapped to its first control')
            page.locator('#collapse-history').dispatch_event('keydown', {'key': 'Escape', 'repeat': True, 'bubbles': True})
            assert page.locator('#history').get_attribute('aria-modal') == 'true'
            page.locator('#collapse-history').press('Escape')
            assert page.locator('#toggle-history').evaluate('e=>e===document.activeElement')
            page.locator('#toggle-history').click(); page.locator('#sidebar-mask').click(position={'x': 650, 'y': 500})
            assert page.locator('#toggle-history').evaluate('e=>e===document.activeElement')
            checks.append('1024 以下自动收起，打开右栏让左栏收起；768 以下抽屉不挤聊天、焦点约束、Escape/蒙层关闭返焦')

            page.locator('#rightbar-open').click(); wait_width(page, '#rightbar', 701)
            assert page.locator('#rightbar').get_attribute('data-sidebar-right-panel') == 'fullscreen'
            page.locator('#rightbar-mode').click(); assert page.locator('#rightbar-open').is_visible()
            page.set_viewport_size({'width': 1440, 'height': 1000})
            assert page.locator('#rightbar-open').is_visible(), 'widening must not reopen a closed pane'
            assert not errors, errors
            checks.append('窄屏右栏自动全屏；退出即收起，恢复宽屏不擅自重开')
            context.close()

            context, page, errors = open_page(browser, f, reduced='no-preference')
            page.locator('#collapse-history').evaluate('e=>e.click()')
            page.wait_for_timeout(45)
            assert page.locator('#history').evaluate("e=>getComputedStyle(e).transitionProperty") == 'width'
            page.locator('#collapse-history').evaluate('e=>e.click()')
            wait_width(page, '#history-column', 280)
            assert page.locator('#sessions').is_visible()
            page.locator('#collapse-history').click()
            page.wait_for_function("() => document.querySelector('#history').classList.contains('sidebar-railIn')")
            wait_width(page, '#history-column', 56)
            page.locator('#collapse-history').click()
            page.wait_for_timeout(50)
            drag(page, '#sidebar-resize', 60)
            wait_width(page, '#history-column', 340)
            page.wait_for_function("() => !document.querySelector('#app-frame').hasAttribute('data-animating')")
            page.locator('.changed-header').first.click()
            page.locator('#rightbar-mode').click()
            wait_width(page, '#rightbar', 1441)
            page.locator('#rightbar-collapse').click()
            assert page.locator('#app-frame').get_attribute('data-rightbar-instant') is not None
            assert page.locator('#rightbar-open').evaluate('e=>e===document.activeElement')
            assert not errors, errors
            checks.append('正常动画下快速反向切换、收起后图标入场、动画中拖拽；全屏关闭即时返焦')
            context.close()
        finally:
            f.close()

        f = fixture([('Start-Sleep -Milliseconds 1500', '.', 10)])
        try:
            context, page, errors = open_page(browser, f)
            f.start(); record = command(f, kind='awaiting_approval')
            page.wait_for_function("id=>document.querySelector(`[data-session-id='${id}']`).dataset.status==='warning'", arg=f.sid)
            page.locator('#new-chat').click()
            page.wait_for_function("() => document.querySelector('#title').textContent==='新对话'")
            decide(f, record)
            page.wait_for_function("id=>document.querySelector(`[data-session-id='${id}']`).dataset.status==='ongoing'", arg=f.sid)
            f.client.wait_finished(f.sid)
            page.wait_for_function("id=>document.querySelector(`[data-session-id='${id}']`).dataset.status==='done'", arg=f.sid)
            page.locator(f'[data-session-id="{f.sid}"]').click()
            page.wait_for_function("id=>document.querySelector(`[data-session-id='${id}']`).dataset.status==='idle'", arg=f.sid)
            checks.append('后台会话通过列表 SSE 实时更新：待审批→运行→完成未读；打开实际聊天后清除提醒')
            assert not errors, errors; context.close()
        finally:
            f.close()
        browser.close()
    evidence = {'outcome': 'passed', 'checks': checks, 'user_projects_modified': False}
    print(json.dumps(evidence, ensure_ascii=False, indent=2))


if __name__ == '__main__': main()
