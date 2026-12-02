import base64
import json
import os
import re
import sqlite3
from contextlib import closing
from unittest.mock import patch
from urllib.error import HTTPError
from .support import ExperienceCase, identity


class ModelsAndTrajectory(ExperienceCase):
    def test_messages_protocol_retries_and_reports_timing(self):
        key = 'local-test-' + identity()
        self.f.required_key = key
        credential_env = 'HOWHOW_TEST_MESSAGES_KEY'
        with patch.dict(os.environ, {credential_env: key}):
            self.f.stop()
            self.f.launch()
        self.c = self.f.client
        settings = self.c.call('/api/settings')
        connection = self.c.call('/api/bootstrap')['connection']
        connection.update({'protocol':'messages','retry':{'retries':1,'initial_delay_ms':100,
                           'maximum_delay_ms':400,'retryable_codes':['503']}})
        profile = {'id':identity(),'name':'Messages','connection':connection,'credential_env':credential_env}
        settings['profiles'] = [profile]
        self.c.call('/api/settings',settings,'PUT')
        self.c.call(f'/api/sessions/{self.sid}/profile',{'id':profile['id']},'PUT')
        catalog = self.c.call('/api/models', {'base_url':connection['base_url'], 'profile_id':profile['id']})
        self.assertEqual([model['id'] for model in catalog['data']], ['mock'])
        self.f.mode = 'messages'
        self.start('messages wire proof')
        settled = self.c.wait_finished(self.sid)
        self.assertEqual(settled['runs'][-1]['state']['outcome'], 'completed')
        self.assertEqual(self.f.last_route, ('/v1/messages','2023-06-01'))
        self.assertIn('messages wire proof',json.dumps(self.f.requests[-1]['messages']))
        self.assertIn('input_schema',self.f.requests[-1]['tools'][0])
        tracked, = self.c.call(f'/api/sessions/{self.sid}/trajectory')['requests']
        self.assertEqual(tracked['usage']['completion_tokens'],4)
        self.assertGreaterEqual(tracked['timing']['first_token_ms'],100)
        self.assertEqual(len(tracked['timing']['retries']),1)
        self.assertNotIn(key,json.dumps(tracked))

    def test_provider_failure_retries_after_restart(self):
        self.f.mode = 'server-failure'
        failed_id = self.start('provider failure persistence')
        snapshot = self.c.wait_finished(self.sid)
        self.assertEqual(snapshot['retry_run'], failed_id)
        self.assertEqual(snapshot['runs'][-1]['provider_failure'], {'kind': 'http', 'status': 503})
        self.f.stop()
        self.f.launch()
        self.c = self.f.client
        self.assertEqual(self.c.snapshot(self.sid)['retry_run'], failed_id)

    def test_request_trajectory_and_provider_shortcuts(self):
        from playwright.sync_api import expect, sync_playwright

        self.start('request trajectory proof')
        self.c.wait_finished(self.sid)
        endpoint = f'/api/sessions/{self.sid}/trajectory'
        trace, = self.c.call(endpoint)['requests']
        self.assertEqual(trace['usage']['completion_tokens'], 80)
        self.assertGreater(trace['input_tokens'], 0)
        detail = self.c.call(endpoint + '/' + trace['id'])
        self.assertIn('request trajectory proof', json.dumps(detail['input']))
        self.assertTrue(any(block['kind'] == 'text' for block in detail['output']))
        other = self.c.call('/api/sessions', {'project': str(self.f.project)})['id']
        with self.assertRaises(HTTPError) as denied:
            self.c.call(f'/api/sessions/{other}/trajectory/' + trace['id'])
        self.assertEqual(denied.exception.code, 404)

        connection = self.c.call('/api/bootstrap')['connection']
        profile = {'id': identity(), 'name': 'Test model', 'connection': connection, 'credential': 'test-provider-key'}
        self.c.call('/api/settings', {'profiles': [profile], 'permission': 'remember_exact'}, 'PUT')
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            page = browser.new_page(viewport={'width': 1500, 'height': 940}, color_scheme='dark')
            page.goto(self.c.url)
            page.get_by_text('request trajectory proof', exact=True).first.click()
            page.get_by_role('tab', name='轨迹', exact=True).click()
            user_record = page.locator('.howhow-trace-record').filter(has_text='用户消息').first
            expect(user_record).to_contain_text('request trajectory proof')
            expect(page.locator('.howhow-trace-record').filter(has_text='助手消息').first).to_be_visible()
            user_record.click()
            inspector = page.get_by_role('complementary', name='轨迹记录详情')
            inspector.get_by_role('tab', name='原始内容').click()
            expect(inspector.locator('pre').first).to_contain_text('request trajectory proof')
            page.evaluate("""path => {
              const fetch = window.fetch;
              window.fetch = (url, options) => {
                if (new URL(url, location.href).pathname !== path || window.detailRequested) {
                  return fetch(url, options);
                }
                window.detailRequested = true;
                return new Promise((_, reject) => options.signal.addEventListener('abort', () => {
                  window.detailAborted = true;
                  reject(options.signal.reason);
                }, { once: true }));
              };
            }""", endpoint + '/' + trace['id'])
            page.locator(f'[data-request-id="{trace["id"]}"]').click()
            page.wait_for_function('window.detailRequested === true')
            page.get_by_role('tab', name='聊天', exact=True).click()
            page.wait_for_function('window.detailAborted === true')
            page.get_by_role('tab', name='轨迹', exact=True).click()
            inspector.get_by_role('tab', name='输入', exact=True).click()
            expect(inspector.locator('pre').first).to_contain_text('request trajectory proof')
            inspector.get_by_role('button', name='关闭轨迹详情').click()
            expect(inspector).to_be_hidden()
            duration = page.get_by_role('button', name='使用实际时长')
            expect(duration).to_have_attribute('aria-pressed', 'false')
            duration.click()
            expect(duration).to_have_attribute('aria-pressed', 'true')
            page.get_by_role('button', name='收起轮次').click()
            expect(user_record).to_have_count(0)
            page.get_by_role('searchbox', name='搜索轨迹').fill('request trajectory proof')
            expect(user_record).to_be_visible()
            page.get_by_role('searchbox', name='搜索轨迹').clear()
            expect(user_record).to_have_count(0)
            mark = page.locator(f'[data-trace-target="{trace["id"]}"]')
            mark.click()
            expect(inspector).to_be_visible()
            expect(user_record).to_be_visible()
            resize = inspector.get_by_role('button', name='调整轨迹详情宽度')
            width = inspector.bounding_box()['width']
            resize.press('ArrowLeft')
            self.assertAlmostEqual(inspector.bounding_box()['width'], width + 16, delta=1)
            inspector.get_by_role('button', name='关闭轨迹详情').click()
            page.locator('#settings').click()
            page.get_by_role('button', name='模型', exact=True).click()
            provider = page.get_by_role('button', name='供应商设置')
            expect(page.locator('.howhow-provider-models')).to_be_hidden()
            provider.click()
            expect(provider).to_have_attribute('aria-expanded', 'true')
            expect(page.locator('.howhow-provider-models')).to_be_visible()
            expect(page.locator('.howhow-provider-card').get_by_role('textbox', name='供应商名称')).to_be_focused()
            page.get_by_role('button', name='取消', exact=True).click()
            expect(provider).to_have_attribute('aria-expanded', 'false')
            expect(provider).to_be_focused()
            provider.click()
            page.get_by_role('textbox', name='供应商名称').fill('本地供应商')
            page.get_by_role('button', name='保存', exact=True).click()
            expect(page.locator('.howhow-provider-card')).to_contain_text('本地供应商')
            self.assertTrue(self.c.call('/api/settings')['profiles'][0]['has_credential'])
            page.get_by_role('button', name='移除提供商 本地供应商').click()
            confirmation = page.get_by_role('dialog', name='移除提供商')
            expect(confirmation).to_be_visible()
            confirmation.get_by_role('button', name='取消').click()
            expect(confirmation).to_be_hidden()
            expect(page.locator('.howhow-provider-card')).to_contain_text('本地供应商')
            provider.click()
            page.get_by_role('button', name='编辑', exact=True).click()
            custom_settings = page.locator('.howhow-model-customized')
            self.assertFalse(custom_settings.evaluate('(node) => node.open'))
            page.get_by_text('自定义设置', exact=True).click()
            expect(page.get_by_role('checkbox', name='传输失败')).to_be_visible()
            expect(page.get_by_role('checkbox', name='未探测到视觉能力时允许图片')).to_be_visible()
            custom_code = page.get_by_role('textbox', name='自定义 HTTP 错误码')
            add_code = page.locator('.howhow-retry-code-entry').get_by_role('button', name='添加', exact=True)
            expect(add_code).to_be_disabled()
            page.get_by_role('combobox', name=re.compile('^思考能力')).select_option('open_ai:levels')
            page.get_by_role('checkbox', name='极高', exact=True).check()
            page.get_by_role('textbox', name='极高档 API 参数值').fill('model-request-xhigh')
            custom_code.fill('529')
            expect(add_code).to_be_enabled()
            custom_code.press('Enter')
            page.get_by_text('退避', exact=True).click()
            page.get_by_role('spinbutton', name='最大延迟（毫秒）').fill('4000')
            page.get_by_role('button', name='保存连接').click()
            expect(page.locator('.howhow-provider-card')).to_contain_text('本地供应商')
            saved = self.c.call('/api/settings')['profiles'][0]
            self.assertEqual(saved['capability']['parameters']['xhigh'], 'model-request-xhigh')
            self.assertIn('529', saved['connection']['retry']['retryable_codes'])
            self.assertEqual(saved['connection']['retry']['maximum_delay_ms'], 4000)
            self.c.call(f'/api/sessions/{self.sid}/profile', {'id':saved['id']}, 'PUT')
            self.c.call(f'/api/sessions/{self.sid}/model', {'model':'mock','reasoning':'xhigh'}, 'PUT')
            self.start('custom reasoning wire proof')
            self.assertEqual(self.c.wait_finished(self.sid)['runs'][-1]['state']['outcome'], 'completed')
            self.assertEqual(self.f.requests[-1]['reasoning_effort'], 'model-request-xhigh')
            page.get_by_role('button', name='快捷键', exact=True).click()
            panel = page.locator('.settings-panel')
            recorders = panel.locator('.howhow-shortcut-recorder')
            def aligned_recorders():
                columns = recorders.evaluate_all('(nodes) => nodes.map(node => node.getBoundingClientRect().x)')
                self.assertGreater(len(columns), 1)
                self.assertAlmostEqual(min(columns), max(columns), delta=1)
            aligned_recorders()
            wide = panel.bounding_box()
            page.set_viewport_size({'width': 931, 'height': 780})
            compact = panel.bounding_box()
            self.assertLess(compact['width'], wide['width'] - 40)
            self.assertLess(compact['height'], wide['height'] - 40)
            aligned_recorders()
            page.set_viewport_size({'width': 390, 'height': 740})
            narrow = panel.bounding_box()
            self.assertAlmostEqual(narrow['width'], 390, delta=1)
            self.assertAlmostEqual(narrow['height'], 740, delta=1)
            self.assertLessEqual(panel.evaluate('(node) => node.scrollWidth'), 390)
            aligned_recorders()
            page.get_by_role('searchbox', name='搜索快捷键').fill('搜索对话')
            recorder = page.get_by_role('dialog', name='设置').get_by_role('textbox', name='搜索对话', exact=True)
            recorder.focus()
            page.keyboard.down('Control')
            page.keyboard.down('KeyJ')
            page.keyboard.down('KeyM')
            page.keyboard.up('KeyM')
            page.keyboard.up('KeyJ')
            page.keyboard.up('Control')
            expect(recorder).to_have_value('Ctrl+J+M')
            page.get_by_role('button', name='移除搜索对话的绑定').click()
            expect(recorder).to_have_value('未绑定')
            page.get_by_role('button', name='恢复全部默认').click()
            page.get_by_role('dialog', name='恢复全部默认').get_by_role('button', name='恢复全部默认').click()
            expect(recorder).to_have_value('Ctrl+K')
            browser.close()

    def test_trajectory_earlier_history_preserves_records_when_requests_arrive(self):
        from playwright.sync_api import expect, sync_playwright

        def add_requests(*indices):
            with closing(sqlite3.connect(self.f.data / 'howhow.sqlite3')) as db, db:
                db.executemany('''INSERT INTO model_requests
                    (session_id, id, run_id, started_ms, kind, input_tokens, request)
                    VALUES (?, ?, 'fixture-run', ?, 'coding', 42, '{}')''',
                    [(self.sid, f'fixture-{index}', 1000 * (index // 2 + 1)) for index in indices])

        self.start('visible trajectory fixture')
        self.c.wait_finished(self.sid)
        add_requests(*range(103))
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            page = browser.new_page(viewport={'width': 1500, 'height': 900})
            page.goto(self.c.url)
            page.get_by_role('tab', name='轨迹', exact=True).click()
            earlier = page.get_by_role('button', name='加载更早的历史', exact=True)
            rows = page.locator('[data-request-id]')
            record_list = page.locator('.howhow-request-list')
            expect(record_list).to_have_attribute('data-record-count', '50')
            self.assertLess(rows.count(), 50)
            expect(page.locator('[data-request-id="fixture-0"]')).to_have_count(0)
            failed = lambda route: route.fulfill(status=503)
            page.route('**/trajectory?before=*', failed)
            earlier.click()
            expect(page.locator('.howhow-request-trajectory [role=alert]')).to_be_visible()
            expect(record_list).to_have_attribute('data-record-count', '50')
            page.unroute('**/trajectory?before=*', failed)
            earlier.click()
            expect(record_list).to_have_attribute('data-record-count', '100')
            add_requests(103)
            page.get_by_role('button', name='刷新请求', exact=True).click()
            expect(record_list).to_have_attribute('data-record-count', '101')
            earlier.click()
            expect(record_list).to_have_attribute('data-record-count', '105')
            expect(earlier).to_be_hidden()
            ledger = page.locator('.howhow-trace-ledger')
            ledger.evaluate('(node) => node.scrollTop = 0')
            expect(page.locator('[data-request-id="fixture-0"]')).to_be_attached()
            ledger.evaluate('(node) => node.scrollTop = node.scrollHeight')
            expect(page.locator('[data-request-id="fixture-103"]')).to_be_attached()
            self.assertLess(rows.count(), 50)
            browser.close()

    def test_profiles_context_fork_attachments_restart(self):
        connection=self.c.call('/api/bootstrap')['connection']
        profile={'id':identity(),'name':'Alternate local backend','connection':connection,'capability':{'kind':'levels','control':'open_ai','template_hash':'operator','levels':['low','medium','high']},'images':False}
        self.c.call('/api/settings',{'profiles':[profile],'permission':'remember_exact'},'PUT')
        self.c.call(f'/api/sessions/{self.sid}/profile',{'id':profile['id']},'PUT')
        self.c.call(f'/api/sessions/{self.sid}/model',{'model':'mock','reasoning':'high'},'PUT')
        aid=identity();upload={'id':aid,'name':'note.txt','data':base64.b64encode(b'attached plain text').decode()}
        first=self.c.call(f'/api/sessions/{self.sid}/attachments',upload)
        self.assertEqual(self.c.call(f'/api/sessions/{self.sid}/attachments',upload),first)
        self.error(f'/api/sessions/{self.sid}/attachments',{**upload,'data':base64.b64encode(b'changed').decode()},code='AttachmentIdConflict')
        text = 'Inspect folder/data.txt'
        self.c.call(f'/api/sessions/{self.sid}/runs', {'client_message_id': identity(), 'text': text, 'attachments': [aid]})
        snapshot=self.c.wait_finished(self.sid)
        self.assertEqual(snapshot['runs'][-1]['state']['outcome'],'completed')
        wire=json.dumps(self.f.requests[-1],ensure_ascii=False)
        self.assertIn(text, wire)
        self.assertIn('attached plain text', wire)
        self.assertEqual(self.f.requests[-1]['reasoning_effort'],'high')
        self.assertNotIn('stored_path',json.dumps(snapshot['experience']))
        context=self.c.call(f'/api/sessions/{self.sid}/context');self.assertGreater(context['messages'],0)
        child=self.c.call(f'/api/sessions/{self.sid}/fork',{})
        self.assertEqual(child['experience']['origin']['session_id'],self.sid)
        self.assertEqual(len(snapshot['messages']),len(child['messages']))
        child_trajectory = self.c.call(f'/api/sessions/{child["id"]}/trajectory')
        self.assertEqual(child_trajectory['requests'], [])
        self.assertTrue(any(record['role'] == 'assistant' for record in child_trajectory['standalone']))
        inherited_input = next(record for record in child_trajectory['standalone'] if record['role'] == 'user')
        self.assertEqual(inherited_input['attachments'][0]['id'], aid)
        inherited = self.c.call(f'/api/sessions/{child["id"]}/trajectory-record/{inherited_input["id"]}')
        self.assertEqual(inherited['text'], text)
        self.assertTrue(set(m['id'] for m in snapshot['messages']).isdisjoint(m['id'] for m in child['messages']))
        self.assertEqual(child['read_references'],[])
        self.assertTrue(all(not r['files'] and r['undo'] is None for r in child['runs']))
        self.assertEqual(child['commands'],[])
        self.f.stop();self.f.launch();self.c=self.f.client
        self.assertEqual(self.c.call('/api/settings')['profiles'][0]['id'],profile['id'])
        self.assertEqual(self.c.snapshot(child['id'])['experience']['origin']['session_id'],self.sid)
        # No history or authority is changed in the parent.
        self.assertEqual(self.c.snapshot(self.sid)['messages'],snapshot['messages'])

    def test_rightbar_can_close_either_empty_split(self):
        from playwright.sync_api import expect, sync_playwright

        self.start()
        self.c.wait_finished(self.sid)
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            page = browser.new_page(viewport={'width': 1600, 'height': 1000}, reduced_motion='reduce')
            page.goto(self.c.url)
            page.get_by_role('button', name='展开右侧栏').click()
            panes = page.locator('#rightbar [data-dock-pane]')
            split = page.locator('#rightbar [data-dock-split-button]')
            closing = page.locator('#rightbar [data-dock-tab-close]')
            split.click()
            expect(panes).to_have_count(2)
            page.locator('#draft').focus()
            page.keyboard.press('Control+Alt+W')
            expect(panes).to_have_count(2)
            expect(page.locator('#draft')).to_be_focused()
            expect(closing).to_have_count(2)
            panes.last.get_by_role('tab', name='新标签页').hover()
            panes.last.locator('[data-dock-tab-close]').click()
            expect(panes).to_have_count(1)
            expect(closing).to_have_count(0)
            split.click()
            panes.first.get_by_role('tab', name='新标签页').focus()
            page.keyboard.press('Control+Alt+W')
            expect(panes).to_have_count(1)
            expect(page.locator('[data-dock-divider]')).to_have_count(0)
            page.reload()
            expect(panes).to_have_count(1)
            expect(closing).to_have_count(0)
            browser.close()
