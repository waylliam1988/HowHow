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
        expected = {'glob', 'grep', 'read_file', 'read_output', 'write_file', 'edit', 'delete_file', 'run', 'ask_user_question'}
        self.assertEqual({row['function']['name'] for row in self.f.requests[-1]['tools']}, expected)
        full_system = self.f.requests[-1]['messages'][0]['content']
        self.assertIn('按当前权限策略自动放行或请求审批', full_system)
        self.assertIn('文件变化后重读', full_system)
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
        self.f.mode = 'question'
        self.start()
        question = wait_for(lambda: next(iter(self.c.snapshot(self.sid)['experience']['questions']), None))
        self.c.call(f'/api/sessions/{self.sid}/questions/{question["id"]}', {'answers': [{'selected': ['乙']}]}, 'PUT')
        self.assertEqual(self.c.wait_finished(self.sid)['experience']['questions'][0]['state']['kind'], 'answered')

    def test_question_batch_limit(self):
        self.f.mode = 'question-max'
        self.start()
        question = wait_for(lambda: next(iter(self.c.snapshot(self.sid)['experience']['questions']), None))
        schema = next(row['function'] for row in self.f.requests[-1]['tools'] if row['function']['name'] == 'ask_user_question')
        batch = schema['parameters']['properties']['questions']
        self.assertEqual(batch['maxItems'], 16)
        self.assertEqual(set(batch['items']['properties']), {'question', 'options', 'multi_select'})
        self.assertEqual(len(question['questions']), 16)
        endpoint = f'/api/sessions/{self.sid}/questions/{question["id"]}'
        skipped = {'selected': []}
        for count in (15, 17):
            self.error(endpoint, {'answers': [skipped] * count}, 'PUT', 'InvalidQuestion')
        self.c.call(endpoint, {'answers': [skipped] * 16}, 'PUT')
        self.c.wait_finished(self.sid)
        self.f.mode = 'question-too-many'
        self.start()
        snapshot = self.c.wait_finished(self.sid)
        self.assertEqual(len(snapshot['experience']['questions']), 1)
        self.assertEqual(snapshot['messages'][-2]['blocks'][-1]['result']['error']['code'], 'InvalidQuestion')

    def test_question_batches_are_rejected_before_side_effects_and_count_once(self):
        for mode in ('question-mixed', 'question-duplicate'):
            with self.subTest(mode=mode):
                self.f.mode = mode
                before = len(self.f.requests)
                run = self.start(mode)
                snapshot = self.c.wait_finished(self.sid)
                self.assertEqual(len(self.f.requests) - before, 3)
                self.assertEqual(snapshot['experience']['questions'], [])
                self.assertFalse((self.f.project / 'must-not-exist.txt').exists())
                self.assertIn('RepeatedToolError', snapshot['runs'][-1]['error'])
                errors = [block['result']['error']['code'] for message in snapshot['messages']
                          if message['run_id'] == run for block in message['blocks'] if block['kind'] == 'tool']
                self.assertEqual(errors, ['QuestionMustBeAlone'] * 6)

    def test_model_question_uses_composer_and_preserves_unsubmitted_answers(self):
        from playwright.sync_api import expect, sync_playwright

        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            page = browser.new_page(viewport={'width': 640, 'height': 720})
            page.goto(self.c.url)
            draft = page.locator('#draft')
            expect(draft).to_have_attribute('contenteditable', 'true')
            draft.fill('保留普通聊天草稿')

            self.f.mode = 'question'
            self.start()
            card = page.locator('#composer-stack .question-card')
            expect(card.get_by_role('heading', name='使用哪个名称？')).to_be_visible()
            expect(draft).to_be_hidden()
            expect(page.locator('#timeline .question-card')).to_have_count(0)
            question = self.c.snapshot(self.sid)['experience']['questions'][0]
            endpoint = f'/api/sessions/{self.sid}/questions/{question["id"]}'
            tool = page.locator('#timeline .question-tool')
            choice = card.get_by_role('radio', name='乙', exact=True)
            choice.click()
            expect(choice).to_have_attribute('aria-checked', 'true')
            self.assertEqual(self.c.snapshot(self.sid)['experience']['questions'][0]['state']['kind'], 'pending')

            card.get_by_role('button', name='收起提问').click()
            expect(choice).to_be_hidden()
            card.get_by_role('button', name='展开提问').click()
            expect(choice).to_have_attribute('aria-checked', 'true')
            card.get_by_role('button', name='关闭提问').click()
            expect(draft).to_have_text('保留普通聊天草稿')
            tool.click()
            expect(choice).to_have_attribute('aria-checked', 'true')
            page.reload()
            expect(choice).to_have_attribute('aria-checked', 'true')

            answer = card.get_by_role('textbox', name='自定义回答')
            answer.fill('第一行')
            answer.press('End')
            answer.press('Shift+Enter')
            answer.type('second line')
            expect(choice).to_have_attribute('aria-checked', 'false')
            expect(answer).to_have_value('第一行\nsecond line')
            page.route('**' + endpoint, lambda route: route.fulfill(status=503, json={'error': {'message': '请重试'}}))
            answer.press('Enter')
            expect(card.get_by_role('alert')).to_have_text('请重试')
            expect(answer).to_have_value('第一行\nsecond line')
            page.unroute('**' + endpoint)
            card.get_by_role('button', name='提交回答').click()
            expect(card).to_have_count(0)
            expect(draft).to_have_text('保留普通聊天草稿')
            expect(page.locator('.question-reply')).to_have_count(1)
            done = self.c.wait_finished(self.sid)
            self.assertEqual(done['runs'][-1]['state']['outcome'], 'completed')
            settled = done['experience']['questions'][0]
            self.assertEqual(settled['state']['answers'][0]['custom'], '第一行\nsecond line')
            blocks = [block for message in done['messages'] for block in message['blocks']]
            self.assertEqual(next(block for block in blocks if block['id'] == settled['block_id'])['result']['answers'],
                             [{'question': '使用哪个名称？', 'selected': [], 'custom': '第一行\nsecond line'}])

            fork = self.c.call(f'/api/sessions/{self.sid}/fork', {})
            fork_page = browser.new_page()
            fork_page.goto(self.c.url)
            fork_page.locator(f'[data-session-id="{fork["id"]}"]').click()
            expect(fork_page.locator('.question-reply')).to_contain_text('second line')
            fork_page.close()
            page.reload()
            expect(page.locator('.question-reply')).to_have_count(1)
            tool.click()
            expect(card.get_by_role('textbox', name='自定义回答')).to_be_disabled()
            expect(card.get_by_role('button', name='提交回答')).to_be_hidden()
            card.get_by_role('button', name='关闭提问').click()
            page.locator('[data-turn-process]').click()
            expect(page.locator('.question-reply')).to_be_visible()

            self.start()
            expect(card.get_by_role('button', name='跳过')).to_be_visible()
            skip_question = self.c.snapshot(self.sid)['experience']['questions'][-1]
            skip_endpoint = f'/api/sessions/{self.sid}/questions/{skip_question["id"]}'
            self.error(skip_endpoint, {'answers': [{'selected': ['甲'], 'custom': '乙'}]}, 'PUT', 'InvalidQuestion')
            card.get_by_role('button', name='跳过').click()
            expect(card).to_have_count(0)
            expect(page.locator('.question-reply').last).to_contain_text('已跳过')
            done = self.c.wait_finished(self.sid)
            self.assertEqual(done['experience']['questions'][-1]['state'], {'kind': 'answered', 'answers': [{'selected': []}]})
            self.c.call(skip_endpoint, {'answers': [{'selected': []}]}, 'PUT')
            self.error(skip_endpoint, {'answers': [{'selected': ['甲']}]}, 'PUT', 'AlreadyAnswered')

            question_message = next(message for message in done['messages']
                                    if any(block['id'] == settled['block_id'] for block in message['blocks']))
            page.set_viewport_size({'width': 1500, 'height': 940})
            page.get_by_role('tab', name='轨迹', exact=True).click()
            page.locator(f'[data-request-id="{question_message["id"]}"]').click()
            page.get_by_role('button', name='查看工具详情 · ask_user_question').click()
            inspection = page.locator('.tool-inspection')
            expect(inspection.get_by_text('询问用户', exact=True)).to_be_visible()
            expect(inspection.locator('.details-fields')).to_contain_text('使用哪个名称？')
            expect(inspection.locator('[data-inspection-saved-output]')).to_contain_text('second line')
            expect(inspection.locator('[data-inspection-preview]')).to_be_empty()
            browser.close()

    def test_question_batch_pages_unselected_options_and_drafts(self):
        from playwright.sync_api import expect, sync_playwright

        self.f.mode = 'question-batch'
        self.start()
        question = wait_for(lambda: next(iter(self.c.snapshot(self.sid)['experience']['questions']), None))
        endpoint = f'/api/sessions/{self.sid}/questions/{question["id"]}'
        self.error(endpoint, {'answers': [{'selected': ['乙']}]}, 'PUT', 'InvalidQuestion')
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            page = browser.new_page(viewport={'width': 640, 'height': 720})
            page.goto(self.c.url)
            card = page.locator('.question-card')
            expect(card.locator('.question-progress')).to_have_text('1 / 3')
            expect(card.get_by_role('button', name='查看下一题', exact=True)).to_be_enabled()
            expect(card.get_by_role('button', name='下一题', exact=True)).to_be_disabled()
            expect(card.get_by_role('radio', name='甲')).not_to_be_checked()
            expect(card.locator('.question-status')).to_have_text('等待回答')
            card.get_by_role('radio', name='乙').click()
            expect(card.locator('.question-progress')).to_have_text('2 / 3')
            expect(card.get_by_role('checkbox', name='日志')).not_to_be_checked()
            expect(card.get_by_role('checkbox', name='预览')).not_to_be_checked()
            card.get_by_role('checkbox', name='日志').click()
            card.get_by_role('textbox').fill('保留日志，另加无障碍支持')
            page.reload()
            expect(card.locator('.question-progress')).to_have_text('2 / 3')
            expect(card.get_by_role('checkbox', name='日志')).to_be_checked()
            expect(card.get_by_role('checkbox', name='预览')).not_to_be_checked()
            expect(card.get_by_role('textbox')).to_have_value('保留日志，另加无障碍支持')
            card.get_by_role('textbox').press('Enter')
            expect(card.locator('.question-progress')).to_have_text('3 / 3')
            card.get_by_role('button', name='跳过').click()
            expect(card).to_have_count(0)
            expect(page.locator('.question-reply')).to_contain_text('已跳过')
            expected = [{'selected': ['乙']},
                        {'selected': ['日志'], 'custom': '保留日志，另加无障碍支持'},
                        {'selected': []}]
            self.assertEqual(self.c.wait_finished(self.sid)['experience']['questions'][0]['state']['answers'], expected)
            page.locator('.question-tool').click()
            expect(card.get_by_role('radio', name='乙')).to_be_disabled()
            card.get_by_role('button', name='查看下一题', exact=True).click()
            expect(card.get_by_role('textbox')).to_have_value('保留日志，另加无障碍支持')
            browser.close()

    def test_pending_question_waits_and_can_stop_from_the_card(self):
        from playwright.sync_api import expect, sync_playwright

        self.f.mode = 'question'
        self.start()
        question = wait_for(lambda: next(iter(self.c.snapshot(self.sid)['experience']['questions']), None))
        requests = len(self.f.requests)
        time.sleep(2.1)
        self.assertEqual(len(self.f.requests), requests)
        self.assertEqual(self.c.snapshot(self.sid)['experience']['questions'][0]['state']['kind'], 'pending')
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            page = browser.new_page()
            page.goto(self.c.url)
            card = page.locator('.question-card')
            card.get_by_role('button', name='停止当前运行').click()
            expect(card).to_have_count(0)
            browser.close()
        done = self.c.wait_finished(self.sid)
        self.assertEqual(done['runs'][-1]['state']['outcome'], 'cancelled')
        self.assertEqual(done['experience']['questions'][0]['state']['kind'], 'cancelled')
        self.error(f'/api/sessions/{self.sid}/questions/{question["id"]}',
                   {'answers': [{'selected': []}]}, 'PUT', 'QuestionClosed')

    def test_restart_closes_pending_questions_without_replaying(self):
        self.f.mode='question';self.start()
        question=wait_for(lambda:next(iter(self.c.snapshot(self.sid)['experience']['questions']),None))
        count=len(self.f.requests);self.f.stop();self.f.launch();self.c=self.f.client
        snapshot=self.c.snapshot(self.sid)
        self.assertEqual(snapshot['experience']['questions'][0]['state']['kind'],'cancelled')
        self.error(f'/api/sessions/{self.sid}/questions/{question["id"]}',{'answers': [{'selected': [], 'custom': 'late'}]},'PUT','QuestionClosed')
        self.assertEqual(len(self.f.requests),count)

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
