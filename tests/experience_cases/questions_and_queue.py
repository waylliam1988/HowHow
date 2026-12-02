import base64
import time
from .support import ExperienceCase, identity, wait_for


class QuestionsAndQueue(ExperienceCase):
    def test_queue_edit_stop_restart_and_pending_steering_edit(self):
        self.f.mode='hold';run=self.start();self.assertTrue(self.f.at_final.wait(5))
        sid=self.sid;queued=identity();steering=identity()
        self.c.call(f'/api/sessions/{sid}/queue',{'id':queued,'text':'before','attachments':[]})
        self.c.call(f'/api/sessions/{sid}/queue/{queued}',{'action':'edit','text':'after'},'PUT')
        self.c.call(f'/api/runs/{run}/steering',{'client_message_id':steering,'text':'old'})
        edited = self.c.call(f'/api/runs/{run}/steering/{steering}/edit',
                             {'id': steering, 'text': 'look at folder/data.txt', 'attachments': []}, 'PUT')
        self.assertEqual(edited['blocks'][0]['text'], 'look at folder/data.txt')
        self.c.call(f'/api/runs/{run}/steering/{steering}/withdraw',{})
        self.error(f'/api/runs/{run}/steering/{steering}/edit',{'id':steering,'text':'cannot','attachments':[]},'PUT','AlreadyIncluded')
        self.c.call(f'/api/runs/{run}/stop',{})
        self.c.wait_finished(sid)
        item=self.c.snapshot(sid)['experience']['queue'][0]
        self.assertEqual(item['state']['kind'],'held');self.assertEqual(item['text'],'after')
        self.f.release.set();self.f.stop();self.f.launch();self.c=self.f.client
        self.assertEqual(self.c.snapshot(sid)['experience']['queue'][0]['state']['kind'],'held')
        self.f.mode='simple';self.c.call(f'/api/sessions/{sid}/queue/{queued}',{'action':'resume'},'PUT')
        wait_for(lambda: any(m['id']==queued for m in self.c.snapshot(sid)['messages']))
        done=self.c.wait_finished(sid)
        self.assertEqual(sum(m['id']==queued for m in done['messages']),1)
        self.error(f'/api/sessions/{sid}/queue/{queued}',{'action':'edit','text':'too late'},'PUT','AlreadyIncluded')

    def test_tool_lists_and_read_only_execution(self):
        self.start()
        self.c.wait_finished(self.sid)
        expected = {'glob', 'grep', 'read_file', 'read_output', 'write_file', 'edit', 'delete_file', 'run'}
        self.assertEqual({row['function']['name'] for row in self.f.requests[-1]['tools']}, expected)
        full_system = self.f.requests[-1]['messages'][0]['content']
        self.assertIn('按当前权限策略自动放行或请求审批', full_system)
        self.assertIn('删除前先读，文件被外部修改后重读', full_system)
        self.assertIn('写入成功后可在下一批继续编辑', full_system)
        self.c.call(f'/api/sessions/{self.sid}/permission', 'read_only', 'PUT')
        self.f.mode = 'readonly-guard'
        self.start()
        done = self.c.wait_finished(self.sid)
        request = self.f.requests[-1]
        self.assertEqual({row['function']['name'] for row in request['tools']},
                         expected - {'run', 'write_file', 'edit', 'delete_file'})
        system = next(message['content'] for message in request['messages'] if message['role'] == 'system')
        self.assertIn('只读权限，可读取、分析和向用户提问', system)
        self.assertEqual(system, system.strip())
        self.assertNotIn('\n\n', system)
        for forbidden in ('PowerShell', 'write_file', 'delete_file', 'timeout_seconds', '编辑用原文'):
            self.assertNotIn(forbidden, system)
        descriptions = {row['function']['name']: row['function']['description'] for row in request['tools']}
        self.assertIn('UTF-8 字节', descriptions['read_output'])
        self.assertIn('按行', descriptions['read_file'])
        errors = [block['result']['error']['code'] for message in done['messages']
                  for block in message['blocks'] if block['kind'] == 'tool']
        self.assertEqual(errors, ['ReadOnly', 'ReadOnly', 'UnknownTool'])
        self.assertFalse((self.f.project / 'must-not-exist.txt').exists())
        self.assertEqual(done['commands'], [])
        self.assertIn('确认后再动手。范围明确则直接继续。', system)

    def test_model_question_and_reply_use_the_normal_composer(self):
        from playwright.sync_api import expect, sync_playwright

        self.f.mode = 'chat-question'
        first_run = self.start('帮我选个名称')
        first = self.c.wait_finished(self.sid)
        self.assertEqual(first['runs'][-1]['state']['outcome'], 'completed')
        question = first['messages'][-1]['blocks'][0]['text']
        self.assertIn('1. 甲（推荐，沿用现有名称）\n2. 乙', question)

        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            page = browser.new_page()
            page.goto(self.c.url)
            expect(page.get_by_text('使用哪个名称？', exact=True)).to_be_visible()
            expect(page.locator('#timeline ol li')).to_have_text(['甲（推荐，沿用现有名称）', '乙'])
            expect(page.locator('.question-card')).to_have_count(0)
            draft = page.locator('#draft[contenteditable=true]')
            expect(draft).to_be_visible()
            draft.fill('第二个')
            with page.expect_response(lambda response:
                                      response.request.method == 'POST'
                                      and response.url.endswith(f'/api/sessions/{self.sid}/runs')) as sent:
                draft.press('Enter')
            self.assertTrue(sent.value.ok)
            self.assertEqual(sent.value.request.post_data_json['text'], '第二个')
            second_run = sent.value.json()['run_id']
            self.assertNotEqual(first_run, second_run)
            expect(page.get_by_text('已选择乙。', exact=True)).to_be_visible()
            browser.close()

        done = self.c.wait_finished(self.sid)
        self.assertEqual([run['id'] for run in done['runs']], [first_run, second_run])
        messages = self.f.requests[-1]['messages']
        self.assertEqual(messages[-2:], [
            {'role': 'assistant', 'content': question},
            {'role': 'user', 'content': '第二个'},
        ])

    def test_retired_question_tool_is_unknown_and_queue_keeps_draining(self):
        self.f.mode = 'retired-question-tool'
        run_id = self.start()
        self.assertTrue(self.f.at_final.wait(5))
        queued_id = identity()
        queued_text = '处理下一条排队消息'
        self.c.call(f'/api/sessions/{self.sid}/queue', {'id': queued_id, 'text': queued_text})
        self.f.release.set()

        def finished_queue_run():
            snapshot = self.c.snapshot(self.sid)
            item = snapshot['experience']['queue'][0]
            latest = snapshot['runs'][-1]
            if (item['state']['kind'] == 'included' and latest['id'] == item['state']['run_id']
                    and latest['state']['kind'] == 'finished'):
                return snapshot
            return None

        done = wait_for(finished_queue_run)
        first_run, queued_run = done['runs']
        self.assertEqual(first_run['id'], run_id)
        self.assertNotEqual(queued_run['id'], run_id)
        self.assertEqual([run['state']['outcome'] for run in done['runs']], ['completed', 'completed'])
        tools = [block for message in done['messages'] if message['run_id'] == run_id
                 for block in message['blocks'] if block['kind'] == 'tool']
        self.assertEqual(len(tools), 1)
        self.assertEqual(tools[0]['name'], 'ask_user_question')
        self.assertEqual(tools[0]['result']['error']['code'], 'UnknownTool')
        self.assertEqual(self.f.requests[-1]['messages'][-1]['content'], queued_text)

    def test_mention_syntax_is_plain_message_text_on_retry(self):
        self.f.mode='hold';mid=identity()
        text = '@file("missing.txt") @folder("missing-folder") @session("missing-session")'
        run=self.c.call(f'/api/sessions/{self.sid}/runs',{'client_message_id':mid,'text':text})['run_id']
        self.assertTrue(self.f.at_final.wait(5))
        user = next(message for message in self.f.requests[-1]['messages'] if message['role'] == 'user')
        self.assertEqual(user['content'], text)
        self.assertEqual(self.c.call(f'/api/sessions/{self.sid}/runs',{'client_message_id':mid,'text':text})['run_id'],run)
        self.c.call(f'/api/runs/{run}/stop',{})
        self.assertEqual(self.c.wait_finished(self.sid)['runs'][-1]['state']['outcome'],'cancelled')
        self.assertFalse(self.c.snapshot(self.sid)['read_references'])

    def test_plain_composer_text_and_inline_queue(self):
        from playwright.sync_api import expect, sync_playwright

        png = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4//8/AAX+Av4N70a4AAAAAElFTkSuQmCC'
        image_id, file_id = identity(), identity()
        for attachment_id, name, encoded in (
            (image_id, 'proof.png', png),
            (file_id, 'note.txt', base64.b64encode(b'durable file').decode()),
        ):
            self.c.call(f'/api/sessions/{self.sid}/attachments', {
                'id': attachment_id, 'name': name, 'data': encoded,
            })
        self.f.mode = 'hold'
        run = self.start('Hold while testing the queue')
        self.assertTrue(self.f.at_final.wait(5))

        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            page = browser.new_page(viewport={'width': 1440, 'height': 980})
            errors = []
            page.on('pageerror', lambda error: errors.append(str(error)))
            page.goto(self.c.url)
            draft = page.locator('#draft[contenteditable=true]')
            expect(page.get_by_role('button', name='添加文件或调用指令')).to_have_count(0)
            for text in ('/files', '@data'):
                draft.fill(text)
                expect(draft).to_have_text(text)
                expect(page.get_by_role('listbox', name='命令候选')).to_have_count(0)
                expect(page.get_by_role('listbox', name='引用候选')).to_have_count(0)
                with page.expect_response(lambda response: response.url.endswith(f'/api/runs/{run}/steering')) as sent:
                    page.get_by_role('button', name='插话发送').click()
                self.assertTrue(sent.value.ok)
                self.assertEqual(sent.value.request.post_data_json['text'], text)

            queue = f'/api/sessions/{self.sid}/queue'
            queued = self.c.call(queue, {
                'id': identity(), 'text': 'first line\nsecond line', 'attachments': [image_id, file_id],
            })['id']
            row = page.locator(f'[data-queued-id="{queued}"]')
            dock = page.locator('[data-queue-dock]')
            expect(dock.locator('.queue-header')).to_be_hidden()
            image = row.get_by_role('img', name='proof.png')
            expect(image).to_be_visible()
            self.assertEqual(image.evaluate('e => [e.naturalWidth, e.getBoundingClientRect().width]'), [1, 24])
            expect(row.locator('.queue-fileName')).to_have_text('note.txt')

            edit = row.get_by_role('button', name='编辑排队消息')
            editor = row.get_by_role('textbox', name='编辑排队消息')
            save = row.get_by_role('button', name='保存排队消息')
            edit.click()
            expect(editor).to_have_value('first line\nsecond line')
            expect(editor).to_be_focused()
            editor.fill(' ')
            expect(save).to_be_disabled()
            editor.press('Escape')
            expect(edit).to_be_focused()
            expect(row.locator('.queue-preview')).to_have_text('first line second line')

            edit.click()
            editor.fill('saved first')
            editor.press('End')
            editor.press('Shift+Enter')
            editor.press_sequentially('saved second')
            editor.evaluate('node => { window.queueEditor = node; node.setSelectionRange(3, 6); }')
            self.c.call(queue, {'id': identity(), 'text': 'second queued item'})
            expect(dock.locator('.queue-count')).to_have_text('2 条待发送消息')
            expect(editor).to_be_focused()
            self.assertTrue(editor.evaluate('node => node === window.queueEditor && node.selectionStart === 3 && node.selectionEnd === 6'))
            expect(editor).to_have_value('saved first\nsaved second')

            page.route(f'**/queue/{queued}', lambda route: route.fulfill(
                status=503, json={'error': {'message': '排队消息暂时无法保存'}},
            ))
            editor.press('Enter')
            expect(page.get_by_role('alert').get_by_text('排队消息暂时无法保存', exact=True).first).to_be_visible()
            expect(save).to_be_enabled()
            expect(editor).to_have_value('saved first\nsaved second')
            page.unroute(f'**/queue/{queued}')
            editor.press('Enter')
            expect(editor).to_be_hidden()
            expect(dock.locator('.queue-list')).to_be_hidden()
            page.reload()
            dock.get_by_role('button', name='2 条待发送消息').click()
            expect(image).to_be_visible()
            expect(row.locator('.queue-preview')).to_have_text('saved first saved second')
            edit.click()
            expect(editor).to_have_value('saved first\nsaved second')
            self.assertEqual(errors, [])
            self.f.release.set()
            browser.close()
