import base64
import json
import re
from urllib.error import HTTPError
from acceptance import MockModel, Client
from .support import ExperienceCase, identity, wait_for


class Sessions(ExperienceCase):
    def test_reconnect_notice_waits_for_snapshot_and_keeps_draft(self):
        from playwright.sync_api import expect, sync_playwright

        self.start('saved conversation')
        self.c.wait_finished(self.sid)
        pattern = re.compile(rf'/api/sessions/{self.sid}/events(?:\?|$)')
        attempts = []
        outcome = 'disconnect'

        def events(route):
            attempts.append(outcome)
            if outcome == 'disconnect':
                if len(attempts) == 1:
                    route.fulfill(status=503, body='Unavailable')
                else:
                    route.fulfill(content_type='text/event-stream', body=': no snapshot\r\n\r\n')
            elif outcome == 'expired':
                route.fulfill(status=401)
            else:
                route.continue_()

        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            page = browser.new_page()
            page.route(pattern, events)
            page.goto(self.c.url)
            draft = page.locator('#draft[contenteditable=true]')
            draft.fill('keep this draft during reconnect')
            notice = page.locator('#connection-status')
            expect(notice).to_be_visible(timeout=3000)
            notice.evaluate("""node => {
                window.connectionNotice = node;
                window.connectionVisibilityChanges = 0;
                new MutationObserver(records => window.connectionVisibilityChanges += records.length)
                    .observe(node, { attributes: true, attributeFilter: ['hidden'] });
            }""")
            for _ in range(40):
                if len(attempts) >= 3:
                    break
                page.wait_for_timeout(100)
            self.assertGreaterEqual(len(attempts), 3)
            self.assertTrue(notice.evaluate("node => node === window.connectionNotice && !node.hidden"))
            self.assertEqual(page.evaluate('window.connectionVisibilityChanges'), 0)
            expect(page.locator('.toast-stack')).to_be_empty()
            expect(draft).to_be_focused()
            page.context.set_offline(True)
            expect(notice).to_have_attribute('data-state', 'offline')
            expect(notice.get_by_role('button', name='连接异常，刷新重试')).to_be_visible()
            offline_count = len(attempts)
            page.wait_for_timeout(1100)
            self.assertEqual(len(attempts), offline_count)
            page.get_by_role('button', name='设置', exact=True).click()
            settings = page.get_by_role('dialog', name='设置', exact=True)
            expect(settings.get_by_role('button', name='跟随系统')).to_be_visible()
            settings.get_by_role('button', name='模型', exact=True).click()
            expect(settings.get_by_role('alert')).to_contain_text('无法读取设置')
            expect(settings.get_by_role('button', name='重试')).to_be_visible()
            settings.get_by_role('button', name='关闭设置').click()
            page.context.set_offline(False)
            retry = notice.get_by_role('button', name=re.compile('重新连接中|连接异常，刷新重试'))
            expect(retry).to_be_visible()
            outcome = 'recover'
            retry.evaluate('(button) => button.click()')
            expect(notice.get_by_role('status')).to_have_text('连接成功')
            expect(notice).to_be_hidden()
            expect(draft).to_have_text('keep this draft during reconnect')

            attempts.clear()
            outcome = 'expired'
            page.reload()
            expect(notice.get_by_role('button', name='凭据已失效，刷新页面')).to_be_visible()
            page.wait_for_timeout(1400)
            self.assertEqual(attempts, ['expired'])
            expect(draft).to_have_text('keep this draft during reconnect')
            browser.close()

    def test_session_panel_fork_file_filters_and_interactive_html(self):
        from playwright.sync_api import expect, sync_playwright

        self.start('fork panel proof')
        self.c.wait_finished(self.sid)
        child = self.c.call(f'/api/sessions/{self.sid}/fork', {})
        self.assertEqual(child['experience']['origin']['inherited_through'], child['messages'][-1]['id'])
        (self.f.project/'folder'/'.hidden.txt').write_text('hidden', encoding='utf-8')
        nested = self.f.project/'folder'/'Nested'
        nested.mkdir()
        (nested/'Match[1].txt').write_text('literal search', encoding='utf-8')
        (nested/'ignore-me.txt').write_text('search filtering', encoding='utf-8')
        (self.f.project/'.ignore').write_text('ignore-me.txt\n', encoding='utf-8')
        (self.f.project/'folder'/'preview.html').write_text(
            '<h1 id="test">before</h1><script src="preview.js"></script>', encoding='utf-8')
        (self.f.project/'folder'/'preview.js').write_text(
            "document.querySelector('h1').textContent = 'local dependency ran';"
            "try { parent.document.body; } catch (error) { document.body.dataset.isolated = error.name; }",
            encoding='utf-8',
        )
        files = f'/api/sessions/{child["id"]}/files'
        without_hidden = [entry['path'] for entry in self.c.call(files, {'path':'folder'})['entries']]
        self.assertNotIn('folder/.hidden.txt', without_hidden)
        filtered = self.c.call(files, {'path':'folder','show_hidden':True,'exclusions':['preview.js']})
        self.assertIn('folder/.hidden.txt', [entry['path'] for entry in filtered['entries']])
        self.assertNotIn('folder/preview.js', [entry['path'] for entry in filtered['entries']])
        self.assertEqual(self.c.call(files, {'query':'ignore-me'})['entries'], [])
        self.assertEqual(self.c.call(files, {'query':'ignore-me', 'respect_ignores':False})['entries'],
                         [{'path':'folder/Nested/ignore-me.txt', 'kind':'file'}])
        apps = self.c.call(f'/api/sessions/{child["id"]}/file-apps', {'path':'folder/data.txt'})
        self.assertIsInstance(apps['applications'], list)
        self.assertTrue(all(app['id'] and app['label'] for app in apps['applications']))

        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            page = browser.new_page(viewport={'width':1600,'height':940}, color_scheme='dark')
            page.add_init_script(f"localStorage.setItem('howhow.last-session', {json.dumps(child['id'])})")
            page.goto(self.c.url)
            expect(page.get_by_text('以上为继承的历史消息', exact=True)).to_be_visible()
            panel = page.locator('#session-panel')
            expect(panel).to_have_attribute('data-mode', 'docked')
            expect(panel).to_be_visible()
            self.assertLess(panel.bounding_box()['height'], 110)
            expect(panel.locator('[data-info-section]')).to_have_count(0)
            directory = panel.locator('.howhow-info-directory')
            folder_name = directory.get_by_text(self.f.project.name, exact=True)
            expect(folder_name).to_be_visible()
            panel_left = panel.bounding_box()['x']
            self.assertAlmostEqual(panel.get_by_role('heading', name='环境').bounding_box()['x'] - panel_left, 14, delta=1)
            self.assertAlmostEqual(directory.locator(':scope > svg').bounding_box()['x'] - panel_left, 14, delta=1)
            self.assertAlmostEqual(folder_name.bounding_box()['x'] - panel_left, 38, delta=1)
            directory.click(button='right')
            expect(page.get_by_role('menuitem', name='复制工作目录')).to_be_visible()
            page.keyboard.press('Escape')
            page.get_by_role('button', name='会话更多操作').click()
            page.get_by_role('menuitem', name='编辑计划').click()
            dialog = page.get_by_role('dialog', name='编辑计划')
            dialog.get_by_role('textbox', name='计划').fill('检查会话面板')
            dialog.get_by_role('button', name='保存').click()
            plan = panel.locator('[data-info-section=plan] .howhow-info-heading')
            expect(plan).to_have_attribute('draggable', 'false')
            task = self.c.call(f'/api/sessions/{child["id"]}/tasks', {
                'prompt': '验证子任务分区', 'title': '验证子任务分区',
            })
            self.c.wait_finished(task['id'])
            page.reload()
            tasks = panel.locator('[data-info-section=tasks]')
            expect(tasks).to_contain_text('验证子任务分区')
            plan.hover()
            expect(plan.locator('.howhow-info-grip')).to_have_css('opacity', '1')
            plan.drag_to(tasks, target_position={'x': 30, 'y': int(tasks.bounding_box()['height']) - 5})
            sections = panel.locator('[data-info-section]')
            expect(sections.first).to_have_attribute('data-info-section', 'tasks')
            page.reload()
            expect(sections.first).to_have_attribute('data-info-section', 'tasks')
            page.set_viewport_size({'width':845,'height':860})
            expect(panel).to_be_hidden()
            page.get_by_role('button', name='会话信息', exact=True).click()
            expect(panel).to_have_attribute('data-mode','overlay')
            expect(panel).to_be_visible()
            page.keyboard.press('Escape')
            expect(panel).to_be_hidden()
            page.evaluate("""() => document.dispatchEvent(new CustomEvent('howhow-open-file',
                {detail:{path:'folder/preview.html'}}))""")
            page.get_by_role('combobox', name='渲染方式').select_option('interactive')
            frame = page.frame_locator('iframe[title="HTML 交互预览"]')
            expect(frame.get_by_role('heading',name='local dependency ran')).to_be_visible()
            expect(frame.locator('body')).to_have_attribute('data-isolated','SecurityError')
            page.keyboard.press('Alt+p')
            expect(page.get_by_role('textbox',name='搜索项目文件')).to_be_focused()
            page.get_by_role('button',name='显示隐藏项').click()
            expect(page.locator('[data-path="folder/.hidden.txt"]')).to_be_visible()
            (self.f.project/'folder'/'after-refresh.txt').write_text('dynamic',encoding='utf-8')
            expect(page.locator('[data-path="folder/after-refresh.txt"]')).to_be_visible(timeout=6000)
            search = page.get_by_role('textbox',name='搜索项目文件')
            search.fill('match[1]')
            expect(page.locator('[data-path="folder/Nested/Match[1].txt"] mark')).to_have_text('Match[1]')
            directories = page.locator('.howhow-file-tree:visible [aria-expanded=true]')
            expect(directories).to_have_count(2)
            search.press('ArrowDown')
            expect(directories.first).to_be_focused()
            page.keyboard.press('Escape')
            expect(search).to_be_focused()
            expect(search).to_have_value('')
            expect(page.locator('[data-path="folder/after-refresh.txt"]')).to_be_visible()
            browser.close()

    def test_workspace_picker_ranks_and_disambiguates(self):
        from playwright.sync_api import expect, sync_playwright

        for parent, title in [('alpha-host', 'Café Editor'), ('beta-host', 'Café Editor'), ('third-host', 'Super Café')]:
            root = self.f.project.parent / parent / title
            root.mkdir(parents=True)
            self.c.call('/api/navigation', {'action':'add_project', 'project':str(root)})
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            page = browser.new_page()
            page.goto(self.c.url)
            page.locator('#hero-project').click()
            popup = page.locator('.workspace-picker')
            search = popup.get_by_role('searchbox', name='搜索工作区')
            expect(search).to_be_focused()
            search.fill('ＣＡＦＥ')
            first = popup.locator('.menu-viewport button:visible').first
            expect(first).to_contain_text('Café Editor')
            expect(popup.locator('.menu-rowPath:visible')).to_have_text(['alpha-host/Café Editor', 'beta-host/Café Editor'])
            search.fill('cfe beta-host')
            expect(popup.locator('.menu-viewport button:visible')).to_have_count(1)
            expect(first).to_contain_text('beta-host/Café Editor')
            expect(popup.get_by_role('menuitem', name='输入目录路径…')).to_be_visible()
            search.press('Enter')
            expect(page.locator('#hero-project-label')).to_have_text('Café Editor')
            browser.close()

    def test_turn_navigation_for_short_tail_and_streaming(self):
        from playwright.sync_api import sync_playwright

        first = self.start('较早的长回答')
        self.c.wait_finished(self.sid)
        self.f.mode = 'rail-short'
        second = self.start('中间的短回答')
        self.c.wait_finished(self.sid)
        last = self.start('最新的短回答')
        self.c.wait_finished(self.sid)

        with sync_playwright() as p:
            browser = p.chromium.launch(channel='msedge', headless=True)
            page = browser.new_page(viewport={'width': 1600, 'height': 1000}, reduced_motion='reduce')
            errors = []
            page.on('pageerror', lambda error: errors.append(str(error)))
            page.goto(self.c.url)
            rail = page.get_by_role('navigation', name='轮次导航')
            mark = lambda run: rail.locator(f'[data-run="{run}"]')
            def current(run):
                page.wait_for_function(
                    'id => document.querySelector(".rail-markActive[aria-current=true]")?.dataset.run === id',
                    arg=run, timeout=3000,
                )
            current(last)
            mark(second).hover()
            self.assertEqual(rail.locator('.rail-previewPrompt').text_content(), '中间的短回答')
            self.assertEqual(rail.locator('.rail-previewResponse').text_content(), '短回答。')
            mark(second).click()
            current(second)
            page.get_by_role('button', name='回到底部').click()
            current(last)

            self.f.mode = 'rail-stream'
            pending = self.start('流式生成中的新问题')
            try:
                page.wait_for_selector(f'[data-run-anchor="{pending}"]')
                mark(first).click()
                current(first)
                page.wait_for_function('document.querySelector("#scroller").scrollTop < 24')
                self.assertTrue(page.get_by_role('button', name='回到底部').is_visible())
            finally:
                self.f.release.set()
            self.c.wait_finished(self.sid)
            page.get_by_text('新增的长回答。', exact=True).first.wait_for(state='attached')
            current(first)
            self.assertLess(page.locator('#scroller').evaluate('(node) => node.scrollTop'), 24)
            page.get_by_role('button', name='回到底部').click()
            current(pending)

            page.get_by_role('tab', name='轨迹').click()
            self.assertFalse(rail.is_visible())
            page.get_by_role('tab', name='聊天').click()
            rail.wait_for()
            page.set_viewport_size({'width': 850, 'height': 900})
            rail.wait_for(state='hidden')
            page.set_viewport_size({'width': 1600, 'height': 1000})
            rail.wait_for()
            self.assertFalse(errors, errors)
            browser.close()

    def test_history_pages_restore_and_queue_steer(self):
        from playwright.sync_api import expect, sync_playwright

        self.f.mode = 'rail-short'
        turns = []
        for index in range(15):
            turns.append(self.start(f'history marker {index}'))
            self.c.wait_finished(self.sid)
        initial = self.c.call(f'/api/sessions/{self.sid}?turns=12')
        self.assertGreater(initial['history_offset'], 0)
        self.assertEqual(initial['turn_outline'][turns[0]]['prompt'], 'history marker 0')
        self.assertNotIn('history marker 0', json.dumps(initial['messages']))
        older = self.c.call(f"/api/sessions/{self.sid}?turns=12&before={initial['history_offset']}")
        self.assertEqual(older['history_offset'], 0)
        self.assertEqual(older['messages'][0]['run_id'], turns[0])

        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            page = browser.new_page(viewport={'width': 1600, 'height': 900}, reduced_motion='reduce')
            page.goto(self.c.url)
            oldest = page.locator(f'[data-run-anchor="{turns[0]}"]')
            draft = page.locator('#draft[contenteditable=true]')
            expect(page.locator('.chat-historyPage')).to_be_visible()
            expect(oldest).to_have_count(0)
            page.locator(f'.rail-mark[data-run="{turns[0]}"]').click()
            expect(oldest).to_be_in_viewport()
            page.reload()
            expect(oldest).to_be_in_viewport()
            draft.focus()
            draft.press('ArrowUp')
            expect(draft).to_have_text('history marker 14')
            draft.press('ArrowDown')
            expect(draft).to_have_text('')
            browser.close()

        self.f.mode = 'hold'
        self.f.at_final.clear()
        run = self.start('hold for promotion')
        self.assertTrue(self.f.at_final.wait(5))
        queue = f'/api/sessions/{self.sid}/queue'
        item = self.c.call(queue, {'id': identity(), 'text': 'one promoted message'})
        move = {'action': 'steer', 'run_id': run}
        first = self.c.call(f"{queue}/{item['id']}", move, 'PUT')
        second = self.c.call(f"{queue}/{item['id']}", move, 'PUT')
        self.assertEqual(first, second)
        rows = [row for row in self.c.snapshot(self.sid)['messages'] if row['id'] == item['id']]
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]['delivery']['kind'], 'pending')
        self.f.release.set()
        self.c.wait_finished(self.sid)

    def test_authenticated_profile_retry_and_html_preview(self):
        from playwright.sync_api import expect, sync_playwright

        key = 'howhow-test-' + identity()
        self.f.required_key = key
        settings = self.c.call('/api/settings')
        connection = self.c.call('/api/bootstrap')['connection']
        profile = {'id': identity(), 'name': 'Authenticated model', 'connection': connection, 'credential': key}
        settings['profiles'] = [profile]
        saved = self.c.call('/api/settings', settings, 'PUT')
        self.assertTrue(saved['profiles'][0]['has_credential'])
        self.assertNotIn(key, json.dumps(saved))
        self.c.call('/api/settings', saved, 'PUT')
        catalog = self.c.call('/api/models', {'base_url': connection['base_url'], 'profile_id': profile['id']})
        self.assertEqual(catalog['data'][0]['id'], connection['model'])
        self.c.call(f'/api/sessions/{self.sid}/profile', {'id': profile['id']}, 'PUT')
        self.f.mode = 'server-failure'
        run = self.start('show retry')
        failed = self.c.wait_finished(self.sid)
        self.assertEqual(failed['retry_run'], run)
        self.assertNotIn(key, json.dumps(failed))

        (self.f.project / 'preview.html').write_text(
            '<h1>HTML fixture</h1><script>document.title="script ran"</script>'
            '<a href="https://example.invalid/">Link</a>', encoding='utf-8',
        )
        self.f.mode = 'simple'
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            page = browser.new_page(viewport={'width': 1440, 'height': 900})
            page.goto(self.c.url)
            page.get_by_role('button', name='重试', exact=True).click()
            finished = wait_for(lambda: (value if len((value := self.c.snapshot(self.sid))['runs']) == 2
                and value['runs'][-1]['state']['kind'] == 'finished' else None))
            self.assertEqual(finished['runs'][-1]['state']['outcome'], 'completed')
            latest = finished['runs'][-1]['id']
            nav = self.c.call(f'/api/sessions/{self.sid}/navigation', {
                'action': 'read', 'run_id': latest, 'read': False, 'manual': True,
            })
            self.assertFalse(nav['summary']['navigation']['reading']['read'])
            self.assertFalse(Client(self.c.url).call('/api/sessions')['sessions'][0]['navigation']['reading']['read'])
            page.evaluate("() => document.dispatchEvent(new CustomEvent('howhow-open-file',{detail:{path:'preview.html'}}))")
            frame = page.frame_locator('iframe.howhow-html-preview')
            expect(frame.get_by_role('heading', name='HTML fixture')).to_be_visible()
            expect(frame.locator('script')).to_have_count(0)
            self.assertIsNone(frame.get_by_text('Link', exact=True).get_attribute('href'))
            self.f.mode = 'hold'
            self.f.at_final.clear()
            self.start('hold for keyboard delivery')
            self.assertTrue(self.f.at_final.wait(5))
            draft = page.locator('#draft[contenteditable=true]')
            draft.fill('use the alternate delivery')
            draft.press('Control+Enter')
            expect(page.locator('.queue-preview')).to_have_text('use the alternate delivery')
            self.f.release.set()
            browser.close()

    def test_rightbar_file_navigation_highlight_and_horizontal_split(self):
        from playwright.sync_api import sync_playwright

        (self.f.project / 'folder' / 'source.txt').write_text(
            ''.join(f'source line {line}\n' for line in range(1, 201)), encoding='utf-8',
        )
        self.start()
        self.c.wait_finished(self.sid)

        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            page = browser.new_page(viewport={'width': 1280, 'height': 900})
            errors = []
            page.on('pageerror', lambda error: errors.append(str(error)))
            page.goto(self.c.url)
            page.wait_for_selector('#draft[contenteditable=true]')

            def open_file(path, line=None):
                page.evaluate(
                    'detail => document.dispatchEvent(new CustomEvent("howhow-open-file", {detail}))',
                    {'path': path, 'line': line},
                )

            open_file('folder/source.txt', 92)
            target = page.locator('[data-file-target="92"]')
            target.wait_for()
            self.assertEqual(target.text_content().rstrip('\r'), 'source line 92')
            port = page.locator('.file-document-scroll')
            position = port.evaluate('e => e.scrollTop')
            self.assertGreater(position, 100)
            target.wait_for(state='detached')
            self.assertEqual(port.evaluate('e => e.scrollTop'), position)
            open_file('folder/source.txt', 92)
            target.wait_for()
            page.reload()
            page.wait_for_selector('.file-document code .line')
            self.assertEqual(page.locator('[data-file-target]').count(), 0)
            self.assertAlmostEqual(port.evaluate('e => e.scrollTop'), position, delta=2)

            page.locator('.file-document-toolbar').get_by_role('button', name='浏览项目文件').click()
            navigator = page.get_by_role('complementary', name='项目文件')
            navigator.locator('.howhow-file-browser').evaluate('e => { window.previewTree = e; }')
            navigator.locator('[data-path="folder/data.txt"]').click()
            page.get_by_text('immutable reference body', exact=True).wait_for()
            tabs = page.locator('[data-dock-tab]')
            self.assertEqual(tabs.count(), 1)
            self.assertEqual(tabs.first.get_attribute('data-dock-tab'), 'file:folder/data.txt')
            self.assertTrue(navigator.locator('.howhow-file-browser').evaluate('e => e === window.previewTree'))
            page.keyboard.press('Escape')
            navigator.wait_for(state='hidden')

            open_file('folder/source.txt')
            source = page.locator('[data-dock-tab="file:folder/source.txt"]')
            source.wait_for()
            page.locator('.file-document:visible').get_by_role('button', name='浏览项目文件').click()
            navigator.locator('.howhow-file-browser').wait_for()
            self.assertTrue(navigator.locator('.howhow-file-browser').evaluate('element => element === window.previewTree'))
            page.locator('[data-dock-tab="file:folder/data.txt"]').click()
            self.assertTrue(navigator.locator('.howhow-file-browser').evaluate('element => element === window.previewTree'))
            requests = []
            def native_action(route):
                requests.append(route.request.post_data_json)
                route.fulfill(json={'opened': True})
            page.route('**/file-action', native_action)
            navigator.locator('[data-path="folder/data.txt"]').click(button='right')
            page.get_by_role('menuitem', name='显示文件位置').click()
            self.assertEqual(requests, [{'action': 'reveal', 'path': 'folder/data.txt'}])
            with self.assertRaises(HTTPError):
                self.c.call(f'/api/sessions/{self.sid}/file-action', {'action':'open','path':'../outside.txt'})
            page.keyboard.press('Escape')
            source.click()
            pane_body = page.locator('[data-dock-pane] [data-dock-pane-body]')
            body = pane_body.bounding_box()
            chip = source.bounding_box()
            page.mouse.move(chip['x'] + 20, chip['y'] + chip['height'] / 2)
            page.mouse.down()
            page.mouse.move(body['x'] + body['width'] * .85, body['y'] + body['height'] * .9, steps=12)
            page.wait_for_selector('[data-dock-drop-active][data-dock-zone="right"]')
            page.mouse.up()
            divider = page.locator('[data-dock-divider="horizontal"]')
            divider.wait_for(state='attached')
            panes = page.locator('[data-dock-pane]')
            self.assertEqual(panes.count(), 2)
            top = page.locator('[data-dock-tab="file:folder/data.txt"]').bounding_box()
            bottom = source.bounding_box()
            self.assertAlmostEqual(top['y'], bottom['y'], delta=1)
            self.assertGreater(bottom['x'] - top['x'], 200)

            handle = divider.bounding_box()
            x, y = handle['x'], handle['y'] + handle['height'] / 2
            page.mouse.move(x, y)
            page.mouse.down()
            page.mouse.move(x + 80, y, steps=8)
            page.mouse.up()
            resized = source.bounding_box()['x']
            self.assertAlmostEqual(resized, bottom['x'] + 80, delta=3)
            page.reload()
            divider.wait_for(state='attached')
            self.assertAlmostEqual(source.bounding_box()['x'], resized, delta=3)
            self.assertEqual(errors, [])
            browser.close()

    def test_edge_integrated_experience(self):
        from playwright.sync_api import sync_playwright
        # Real mutation supplies tracked diffs and tool timing records.
        self.f.mode='mutation';self.start();self.c.wait_finished(self.sid)
        trajectory = self.c.call(f'/api/sessions/{self.sid}/trajectory')
        tools = [event for row in trajectory['requests'] for event in row['events'] if event['kind'] == 'tool']
        self.assertCountEqual([event['preview'] for event in tools], ['read_file', 'edit'])
        for event in tools:
            self.assertGreater(event['started_ms'], 0)
            self.assertGreaterEqual(event['elapsed_ms'], 0)
        (self.f.project/'preview.md').write_text('# Preview heading\n\n```diff\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n+new\n```\n',encoding='utf-8')
        (self.f.project/'table.csv').write_text('Name,Value\n中文,42\n',encoding='utf-8-sig')
        (self.f.project/'image.png').write_bytes(base64.b64decode('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aCZkAAAAASUVORK5CYII='))
        with sync_playwright() as p:
            browser=p.chromium.launch(channel='msedge',headless=True)
            context=browser.new_context(viewport={'width':1600,'height':1000},permissions=['clipboard-read','clipboard-write'])
            page=context.new_page();errors=[];page.on('pageerror',lambda error:errors.append(str(error)))
            page.goto(self.c.url);page.wait_for_selector('#draft[contenteditable=true]')
            # Copy feedback swaps artwork and restores it, rather than only changing tooltip.
            copy=page.locator('.actions-actions button[aria-label="复制"]').first
            if copy.count()==0:copy=page.locator('button[aria-label="复制"]').first
            copy.click();page.wait_for_selector('button[aria-label="已复制"] svg[data-icon="check-outline"]')
            page.wait_for_timeout(1100);self.assertEqual(page.locator('button[aria-label="已复制"]').count(),0)
            page.locator('button[aria-label="设置"]').click();page.wait_for_selector('dialog.howhow-settings[open]')
            page.get_by_role('button',name='快捷键',exact=True).click();field=page.get_by_role('textbox',name='新对话',exact=True);field.focus();field.press('Control+Shift+N')
            conflict=page.locator('.howhow-settings').get_by_role('textbox',name='搜索对话',exact=True);conflict.focus();conflict.press('Control+Shift+N');self.assertIn('冲突',page.locator('.howhow-settings .dialog-error').inner_text())
            page.set_viewport_size({'width':390,'height':900});self.assertLessEqual(page.locator('.settings-panel').evaluate('(node)=>node.scrollWidth'),390);page.set_viewport_size({'width':1600,'height':1000})
            page.get_by_role('button',name='关闭设置').click()
            # Remapped search opens a real search surface; test shortcuts without browser new-window effects.
            page.evaluate("localStorage.setItem('howhow.preferences', JSON.stringify({...JSON.parse(localStorage.getItem('howhow.preferences')),shortcuts:{search:'Ctrl+Shift+K'}}))")
            page.reload();page.wait_for_selector('#draft[contenteditable=true]');page.keyboard.press('Control+Shift+K');page.wait_for_selector('#session-search:visible');page.keyboard.press('Escape')
            page.locator('.changed-header').first.click();page.wait_for_selector('#changes-body .compare-number');page.locator('#changes-body button[aria-label="并排比较"]').first.click();page.wait_for_selector('#changes-body [data-diff-layout="split"] .compare-column');page.wait_for_selector('#changes-body .compare-text span[style]',state='attached')
            self.assertIn('return 2',page.locator('#changes-body').inner_text());page.locator('#rightbar-collapse').click()
            page.locator('.usage-trigger').first.click();page.wait_for_selector('[data-stat-panel]');self.assertIn('缓存命中',page.locator('[data-stat-panel]').inner_text());page.keyboard.press('Escape')
            page.locator('.meter-trigger').click();page.wait_for_selector('.meter-panel');page.locator('.meter-panel').get_by_text('系统提示',exact=True).wait_for();self.assertIn('系统提示',page.locator('.meter-panel').inner_text());page.keyboard.press('Escape')
            page.locator('#collapse-history').click();page.wait_for_timeout(250)
            handle=page.locator('[data-width-handle="right"]');handle.focus();handle.press('ArrowRight');self.assertIsNotNone(page.evaluate('JSON.parse(localStorage.getItem("howhow.preferences")).width'))

            page.locator('#collapse-history').click();page.wait_for_timeout(250)
            # @ candidates insert a reference chip, F5 preserves the original token.
            draft=page.locator('#draft');draft.fill('@data');page.wait_for_selector('.howhow-input-assist');page.locator('.howhow-input-assist button').filter(has_text='folder/data.txt').first.click()
            self.assertEqual(draft.locator('[data-reference-token]').count(),1)
            page.reload();page.wait_for_selector('#draft [data-reference-token]')
            # File previews go through actual authenticated sandboxed resource endpoints.
            def open_file(path,line=None):
                page.evaluate('detail=>document.dispatchEvent(new CustomEvent("howhow-open-file",{detail}))',{'path':path,'line':line})
            open_file('preview.md');page.wait_for_selector('.file-document-toolbar select[aria-label="渲染方式"]');page.locator('.file-document-toolbar select[aria-label="渲染方式"]').last.select_option('rendered');page.get_by_role('heading',name='Preview heading',exact=True).wait_for()
            open_file('table.csv');page.wait_for_selector('.howhow-sheet td');self.assertIn('中文',page.locator('.howhow-sheet').inner_text())
            open_file('image.png');page.wait_for_selector('.howhow-document-image');page.wait_for_function('() => document.querySelector(".howhow-document-image")?.naturalWidth===1')
            # Multi-file tabs survive reload; narrow mode keeps conversation usable.
            page.reload();page.wait_for_selector('.howhow-document-image');page.set_viewport_size({'width':390,'height':900});page.wait_for_timeout(350)
            self.assertLessEqual(page.evaluate('document.documentElement.scrollWidth'),390)
            self.assertEqual(errors,[])
            browser.close()
