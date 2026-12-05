"""Real Edge verification of stage-two diffs, Undo, conflicts, and stale responses."""

import json
from playwright.sync_api import expect, sync_playwright

from acceptance import MockModel
from mutation_acceptance import MutationFixture, ORIGINAL, DELETED


class RoundModel(MockModel):
    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        fixture = self.server.fixture
        fixture.requests.append(request)
        number = len(fixture.requests)
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        if fixture.mode == 'edit-summary' and number <= 3:
            name = 'read_file' if number == 1 else 'edit'
            arguments = {'path': 'sample.py'}
            if number > 1:
                arguments['content'] = 'Before\n' if number == 2 else 'After\n'
            delta = {'tool_calls': [{'index': 0, 'id': f'summary-{number}', 'type': 'function', 'function': {
                'name': name, 'arguments': json.dumps(arguments),
            }}]}
            finish = 'tool_calls'
        elif number in (1, 3):
            delta = {'tool_calls': [{'index': 0, 'id': f'edit-round-{number}', 'type': 'function', 'function': {
                'name': 'write_file', 'arguments': json.dumps({'path': f'round-{number}.txt', 'content': '回归测试\n'}),
            }}]}
            finish = 'tool_calls'
        else:
            delta, finish = {'content': '完成。'}, 'stop'
        self.wfile.write(('data: ' + json.dumps({'choices': [{'index': 0, 'delta': delta, 'finish_reason': finish}]})
                          + '\n\ndata: [DONE]\n\n').encode())


def changes_menu(browser):
    fixture = MutationFixture(model_handler=RoundModel)
    try:
        page = browser.new_page(viewport={'width': 1440, 'height': 900})
        page.add_init_script(f"localStorage.setItem('howhow.last-session',{json.dumps(fixture.sid)})")
        page.goto(fixture.client.url)
        page.locator('#draft').wait_for()
        page.locator('#rightbar-open').click()
        if page.locator('.dock-addTab').count():
            page.locator('.dock-addTab').first.click()
        page.get_by_role('button', name='文件改动', exact=True).click()
        page.get_by_text('暂无文件改动记录', exact=True).wait_for()
        assert page.locator('#changes-run').is_hidden()
        assert page.locator('#changes-actions').is_hidden()
        assert page.get_by_role('menu').count() == 0

        first = fixture.start()
        fixture.client.wait_finished(fixture.sid)
        expect(page.locator('#changes-run-label')).to_have_text('第 1 轮改动 · 1 个文件')
        page.locator('#changes-body').get_by_role('button', name='round-1.txt', exact=True).wait_for()
        assert page.locator('#changes-run').is_hidden()
        assert page.get_by_role('button', name='刷新', exact=True).is_visible()
        page.wait_for_function("()=>!document.querySelector('#undo-run').disabled")

        second = fixture.start()
        fixture.client.wait_finished(fixture.sid)
        choose = page.get_by_role('button', name='第 1 轮改动 · 1 个文件', exact=True)
        choose.wait_for()
        choose.click()
        popup = page.locator('.changes-run-menu')
        options = popup.get_by_role('menuitemradio')
        assert options.all_inner_texts() == ['第 2 轮改动 · 1 个文件', '第 1 轮改动 · 1 个文件']
        assert options.nth(1).get_attribute('aria-checked') == 'true'
        choose.click()
        popup.wait_for(state='detached')
        choose.press('Enter')
        options.first.press('Enter')
        page.locator(f'[data-dock-tab="changes:{second}"][aria-selected="true"]').wait_for()
        page.locator('#changes-body').get_by_role('button', name='round-3.txt', exact=True).wait_for()
        with page.expect_request(f'**/api/runs/{second}/changes'):
            page.get_by_role('button', name='刷新', exact=True).click()
        page.wait_for_function("()=>!document.querySelector('#undo-run').disabled")
        page.locator('#undo-run').click()
        expect(page.locator('#changes-status')).to_have_text('本轮文件工具改动已恢复。')
        assert (fixture.project / 'round-1.txt').is_file()
        assert not (fixture.project / 'round-3.txt').exists()
        page.get_by_role('button', name='第 2 轮改动 · 1 个文件', exact=True).click()
        options.get_by_text('第 1 轮改动 · 1 个文件', exact=True).click()
        page.locator(f'[data-dock-tab="changes:{first}"][aria-selected="true"]').wait_for()
        page.close()
        return {'check': '文件改动面板零轮静态空态、单轮标题、多轮菜单与指定轮次的刷新和 Undo'}
    finally:
        fixture.close()


def edit_summary(browser):
    fixture = MutationFixture('edit-summary', model_handler=RoundModel)
    try:
        (fixture.project / 'sample.py').write_bytes(b'Before\n')
        fixture.start()
        fixture.client.wait_finished(fixture.sid)
        page = browser.new_page(viewport={'width': 1440, 'height': 900})
        page.add_init_script(f"localStorage.setItem('howhow.last-session',{json.dumps(fixture.sid)})")
        page.goto(fixture.client.url)
        page.locator('[data-turn-process]').click()
        tools = page.locator(".row-root[data-tool='edit']")
        expect(tools).to_have_count(2)
        for tool, status in [(tools.nth(0), '无变化'), (tools.nth(1), '已修改')]:
            row = tool.locator('[data-disclosure-row]')
            expect(row.locator('.row-summarySuffix').first).to_have_text(status)
            expect(row).not_to_contain_text('完整覆盖')
            row.click()
            expect(tool.get_by_text('匹配方式 · 完整覆盖', exact=True)).to_be_visible()
        expect(tools.nth(0).locator('[data-diff]')).to_have_count(0)
        expect(tools.nth(1).locator('[data-diff]')).to_be_visible()
        page.close()
        return {'check': '编辑无变化和已修改摘要、两种完整覆盖详情及真实 diff'}
    finally:
        fixture.close()


def main():
    checks = []
    errors = []
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch(channel='msedge', headless=True)
        checks.append(edit_summary(browser))
        checks.append(changes_menu(browser))
        for mode in ('cycle', 'external'):
            fixture = MutationFixture(mode)
            try:
                client = fixture.client
                context = browser.new_context(viewport={'width': 1440, 'height': 1000}, device_scale_factor=1)
                context.add_init_script(f"localStorage.setItem('howhow.last-session',{json.dumps(fixture.sid)})")
                page = context.new_page()
                page.on('pageerror', lambda error: errors.append(str(error)))
                page.goto(client.url)
                page.wait_for_function("() => document.querySelector('#draft').contentEditable === 'true'")
                page.locator('#draft').fill('读取并修改测试文件，再创建和删除文件。')
                page.get_by_role('button', name='发送', exact=True).click()
                assert fixture.at_final.wait(10)
                run = client.snapshot(fixture.sid)['runs'][-1]['id']
                page.locator('#rightbar-open').click()
                if page.locator('.dock-addTab').count():
                    page.locator('.dock-addTab').first.click()
                page.get_by_role('button', name='文件改动', exact=True).click()
                page.wait_for_selector('#changes-body [data-diff]')
                assert page.locator('#undo-run').is_disabled(), 'active run must keep Undo disabled'
                fixture.release.set()
                client.wait_finished(fixture.sid)
                page.wait_for_function("() => !document.querySelector('#undo-run').disabled")
                assert page.locator('#changes-notice').inner_text() == 'Undo 仅恢复文件工具改动；Shell 可能产生额外修改。'
                assert page.locator('#changes-body .change-entry').count() == 3
                assert 'return 1' in page.locator('#changes-body').inner_text()
                assert ('return 30' if mode == 'external' else 'return 3') in page.locator('#changes-body').inner_text()
                checks.append({'check': '真实 before→最终 after、三文件 diff、运行中禁用 Undo', 'mode': mode})
                page.locator('#rightbar-collapse').click()
                page.locator('[data-turn-process]').click()
                tool = page.locator(".row-root[data-tool='edit'][data-state='ok']").first
                tool.locator('[data-disclosure-row]').click()
                tool.locator('[data-diff]').wait_for()
                assert '统一空格缩进偏移 +2' in tool.inner_text()
                lines = tool.locator('[data-diff] .diff-line').all_text_contents()
                page.reload()
                tool = page.locator(".row-root[data-tool='edit'][data-state='ok']").first
                tool.locator('[data-diff]').wait_for()
                assert tool.locator('[data-diff] .diff-line').all_text_contents() == lines
                checks.append({'check': '编辑匹配模式、展开 diff 后 F5 保留相同行内容', 'mode': mode})
                tool.hover()
                requests_before_inspect = len(fixture.requests)
                tool.get_by_role('button', name='查看详情').click()
                page.wait_for_function("() => document.querySelector('[data-inspection-saved-output]').textContent.includes('uniform_space_indent')")
                assert len(fixture.requests) == requests_before_inspect, 'inspection must never run the tool/model again'
                assert 'read_reference' not in page.locator('.tool-inspection').inner_text()
                page.locator('#rightbar-collapse').click()
                created = page.locator(".row-root[data-tool='write_file']")
                created.locator('[data-disclosure-row]').click()
                diff = created.locator('[data-diff]')
                middle = diff.get_by_text('新建内容 17', exact=True)
                assert not middle.is_visible()
                diff.get_by_role('button', name='展开 27 行').click()
                middle.wait_for()
                unfolded = diff.locator('.diff-add').all_text_contents()
                assert unfolded == [f'新建内容 {index}' for index in range(35)]
                page.reload()
                diff.wait_for()
                diff.get_by_role('button', name='展开 27 行').click()
                assert diff.locator('.diff-add').all_text_contents() == unfolded
                checks.append({'check': '查看已保存结果时不会重新执行工具，刷新后仍可展开并读取完整 diff', 'mode': mode})
                page.locator('#rightbar-open').click()
                page.locator('[data-dock-kind="changes"]').click()
                page.wait_for_function("() => !document.querySelector('#undo-run').disabled")
                if mode == 'external':
                    assert '含外部修改，无法自动 Undo' in page.locator('#changes-body').inner_text()
                page.locator('#undo-run').click()
                page.wait_for_function("() => /已恢复|存在冲突/.test(document.querySelector('#changes-status').textContent)")
                if mode == 'cycle':
                    assert '已恢复' in page.locator('#changes-status').inner_text()
                    assert (fixture.project / 'sample.py').read_bytes() == ORIGINAL
                    assert (fixture.project / 'delete.txt').read_bytes() == DELETED
                    assert not (fixture.project / 'created.txt').exists()
                    assert page.locator('#undo-run').is_disabled()
                else:
                    assert '存在冲突' in page.locator('#changes-status').inner_text()
                    assert b'return 30' in (fixture.project / 'sample.py').read_bytes()
                    assert (fixture.project / 'created.txt').exists()
                    assert not (fixture.project / 'delete.txt').exists()
                checks.append({'check': 'Undo 原样恢复' if mode == 'cycle' else '外部修改后继续编辑，Undo 冲突且不写其他文件', 'mode': mode})

                if mode == 'external':
                    # Delay a real completed response until after switching to another chat.
                    switched = []
                    def delayed_undo(route):
                        response = route.fetch()
                        page.locator('#new-chat').click()
                        page.wait_for_function("() => document.querySelector('#timeline').textContent.trim() === ''")
                        switched.append(True)
                        route.fulfill(response=response)
                    page.route(f'**/api/runs/{run}/undo', delayed_undo)
                    page.locator('#undo-run').click()
                    page.wait_for_timeout(150)
                    assert switched
                    assert page.locator('#changes-panel').is_hidden()
                    assert not page.locator('#notice').is_visible()
                    assert page.locator('.changed-header').count() == 0
                    checks.append({'check': '切换聊天后迟到的 Undo 响应不打开抽屉或污染新聊天'})
                context.close()
            finally:
                fixture.close()
        browser.close()
    assert not errors, errors
    evidence = {'outcome': 'passed', 'checks': checks, 'errors': errors}
    print(json.dumps(evidence, ensure_ascii=False, indent=2))


if __name__ == '__main__':
    main()
