"""Real Edge verification of stage-two diffs, Undo, conflicts, and stale responses."""

import json
from playwright.sync_api import sync_playwright

from mutation_acceptance import MutationFixture, ORIGINAL, DELETED


def main():
    checks = []
    errors = []
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch(channel='msedge', headless=True)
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
                page.locator('.changed-header').first.click()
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
