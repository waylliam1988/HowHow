import base64
import json
import threading
from .support import ExperienceCase, identity, wait_for


class QuestionsAndQueue(ExperienceCase):
    def test_queue_edit_stop_restart_and_pending_reference_edit(self):
        self.f.mode='hold';run=self.start();self.assertTrue(self.f.at_final.wait(5))
        sid=self.sid;queued=identity();steering=identity()
        self.c.call(f'/api/sessions/{sid}/queue',{'id':queued,'text':'before','attachments':[]})
        self.c.call(f'/api/sessions/{sid}/queue/{queued}',{'action':'edit','text':'after'},'PUT')
        self.c.call(f'/api/runs/{run}/steering',{'client_message_id':steering,'text':'old'})
        self.c.call(f'/api/runs/{run}/steering/{steering}/edit',{'id':steering,'text':'look @file("folder/data.txt")','attachments':[]},'PUT')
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

    def test_question_plan_and_read_only_child_task(self):
        self.f.mode='question';self.start()
        question=wait_for(lambda: (self.c.snapshot(self.sid)['experience']['questions'] or [None])[0])
        self.c.call(f'/api/sessions/{self.sid}/questions/{question["id"]}',{'answer':'乙'},'PUT')
        done=self.c.wait_finished(self.sid);self.assertEqual(done['experience']['questions'][0]['state']['answer'],'乙')
        plan=[{'text':'inspect','state':'done'},{'text':'verify','state':'running'}]
        self.c.call(f'/api/sessions/{self.sid}/plan',plan,'PUT')
        self.assertEqual(self.c.snapshot(self.sid)['experience']['plan'],plan)
        self.f.mode='taskguard';child=self.c.call(f'/api/sessions/{self.sid}/tasks',{'prompt':'check only','title':'readonly'})
        wait_for(lambda:self.c.snapshot(child['id'])['runs'])
        done=self.c.wait_finished(child['id'])
        self.assertEqual(done['experience']['permission'],'read_only')
        self.assertFalse((self.f.project/'must-not-exist.txt').exists());self.assertEqual(done['commands'],[])
        self.error(f'/api/sessions/{child["id"]}/permission','allow_commands','PUT','ReadOnlyTask')
        self.error(f'/api/sessions/{child["id"]}/terminals',{'cwd':'.'},code='ReadOnly')

    def test_model_question_uses_composer_and_preserves_unsubmitted_answers(self):
        from playwright.sync_api import expect, sync_playwright

        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            page = browser.new_page(viewport={'width': 640, 'height': 720})
            page.goto(self.c.url)
            draft = page.locator('#draft')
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
            choice = card.get_by_role('button', name='乙', exact=True)
            choice.click()
            expect(choice).to_have_attribute('aria-pressed', 'true')
            self.assertEqual(self.c.snapshot(self.sid)['experience']['questions'][0]['state']['kind'], 'pending')

            card.get_by_role('button', name='收起提问').click()
            expect(choice).to_be_hidden()
            card.get_by_role('button', name='展开提问').click()
            expect(choice).to_have_attribute('aria-pressed', 'true')
            card.get_by_role('button', name='关闭提问').click()
            expect(draft).to_have_text('保留普通聊天草稿')
            tool.click()
            expect(choice).to_have_attribute('aria-pressed', 'true')
            page.reload()
            expect(choice).to_have_attribute('aria-pressed', 'true')

            answer = card.get_by_role('textbox', name='自定义回答')
            answer.fill('第一行')
            answer.press('End')
            answer.press('Shift+Enter')
            answer.type('second line')
            expect(choice).to_have_attribute('aria-pressed', 'false')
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
            self.assertEqual(settled['state']['answer'], '第一行\nsecond line')
            blocks = [block for message in done['messages'] for block in message['blocks']]
            self.assertEqual(next(block for block in blocks if block['id'] == settled['block_id'])['result']['answer'],
                             '第一行\nsecond line')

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
            self.error(skip_endpoint, {'answer': '甲', 'skip': True}, 'PUT', 'InvalidQuestion')
            card.get_by_role('button', name='跳过').click()
            expect(card).to_have_count(0)
            expect(page.locator('.question-reply').last).to_contain_text('已跳过')
            done = self.c.wait_finished(self.sid)
            self.assertEqual(done['experience']['questions'][-1]['state'], {'kind': 'skipped'})
            self.c.call(skip_endpoint, {'skip': True}, 'PUT')
            self.error(skip_endpoint, {'answer': '甲'}, 'PUT', 'AlreadyAnswered')
            browser.close()

    def test_question_batch_pages_recommendations_and_timer_hold(self):
        from playwright.sync_api import expect, sync_playwright

        self.f.mode = 'question-batch'
        self.start()
        question = wait_for(lambda: next(iter(self.c.snapshot(self.sid)['experience']['questions']), None))
        endpoint = f'/api/sessions/{self.sid}/questions/{question["id"]}'
        self.error(endpoint, {'answers': [{'id': 'name', 'selected': ['乙']}]}, 'PUT', 'InvalidQuestion')
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            page = browser.new_page(viewport={'width': 640, 'height': 720})
            page.goto(self.c.url)
            card = page.locator('.question-card')
            expect(card.locator('.question-progress')).to_have_text('1 / 3')
            expect(card.get_by_role('radio', name='甲')).to_be_checked()
            expect(card.get_by_text('示例项目', exact=True)).to_be_visible()
            expect(card.locator('.question-waitStatus')).to_contain_text('秒后继续工作')
            card.get_by_role('textbox').focus()
            expect(card.locator('.question-waitStatus')).to_contain_text('已暂停')
            page.locator('#title').click()
            expect(card.locator('.question-waitStatus')).to_contain_text('秒后继续工作')
            card.get_by_role('button', name='慢慢回答').click()
            expect(card.locator('.question-waitStatus')).to_have_text('会一直等你回答')
            card.get_by_role('radio', name='乙').click()
            expect(card.locator('.question-progress')).to_have_text('2 / 3')
            expect(card.get_by_role('checkbox', name='日志')).to_be_checked()
            expect(card.get_by_role('checkbox', name='预览')).to_be_checked()
            card.get_by_role('checkbox', name='预览').click()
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
            expected = [{'id': 'name', 'selected': ['乙']},
                        {'id': 'features', 'selected': ['日志 (Recommended)'], 'custom': '保留日志，另加无障碍支持'},
                        {'id': 'notes', 'selected': []}]
            self.assertEqual(self.c.wait_finished(self.sid)['experience']['questions'][0]['state']['answers'], expected)
            page.locator('.question-tool').click()
            expect(card.get_by_role('radio', name='乙')).to_be_disabled()
            card.get_by_role('button', name='下一题').click()
            expect(card.get_by_role('textbox')).to_have_value('保留日志，另加无障碍支持')
            browser.close()

    def test_question_windows_have_independent_countdowns(self):
        from playwright.sync_api import expect, sync_playwright

        self.f.mode = 'question-windows'
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            first, second = browser.new_page(), browser.new_page()
            first.goto(self.c.url)
            second.goto(self.c.url)
            expect(first.locator('#draft')).to_be_visible()
            expect(second.locator('#draft')).to_be_visible()
            self.start('multiwindow countdown')
            hold = first.get_by_role('button', name='慢慢回答')
            hold.click()
            expect(first.locator('.question-waitStatus')).to_have_text('会一直等你回答')
            expect(second.locator('.question-waitStatus')).to_contain_text('秒后继续工作')
            # Reload restores the first browser's answer choice without changing the other browser's clock.
            first.reload()
            expect(first.locator('.question-waitStatus')).to_have_text('会一直等你回答')
            expect(second.locator('.question-waitStatus')).to_have_text('已继续工作，仍可回答', timeout=12000)
            expect(first.locator('.question-waitStatus')).to_have_text('已继续工作，仍可回答')
            self.assertEqual(self.c.wait_finished(self.sid)['experience']['questions'][0]['state']['kind'], 'continued')
            browser.close()

    def test_timed_question_can_be_answered_after_completion_and_restart(self):
        self.f.mode = 'question-timed'
        self.start()
        done = self.c.wait_finished(self.sid)
        item = done['experience']['questions'][0]
        self.assertEqual(item['state']['kind'], 'continued')
        self.assertTrue(any(block.get('result', {}).get('pending') for message in done['messages']
                            for block in message['blocks'] if block.get('result')))
        self.f.stop()
        self.f.launch()
        self.c = self.f.client
        endpoint = f'/api/sessions/{self.sid}/questions/{item["id"]}'
        answers = [{'id': row['id'], 'selected': [], 'custom': '补答'} for row in item['questions']]
        self.c.call(endpoint, {'answers': answers}, 'PUT')
        done = self.c.wait_finished(self.sid)
        self.assertEqual(len(done['runs']), 2)
        state = done['experience']['questions'][0]['state']
        self.assertEqual(state['answers'], answers)
        late = next(message for message in done['messages'] if message['id'] == state['message_id'])
        self.assertEqual(json.loads(late['blocks'][0]['text'])['kind'], 'answer_to_pending_question')
        self.assertTrue(any('answer_to_pending_question' in str(message.get('content'))
                            for message in self.f.requests[-1]['messages']))
        self.c.call(endpoint, {'answers': answers}, 'PUT')
        self.assertEqual(len(self.c.snapshot(self.sid)['runs']), 2)

    def test_timed_question_reply_waits_for_the_next_model_request(self):
        self.f.timed_continued = threading.Event()
        self.f.mode = 'question-live'
        self.start()
        self.assertTrue(self.f.timed_continued.wait(12))
        question = self.c.snapshot(self.sid)['experience']['questions'][0]
        self.assertEqual(question['state']['kind'], 'continued')
        endpoint = f'/api/sessions/{self.sid}/questions/{question["id"]}'
        answers = [{'id': row['id'], 'selected': [], 'custom': '补答'} for row in question['questions']]
        self.c.call(endpoint, {'answers': answers}, 'PUT')
        current = self.c.snapshot(self.sid)
        queued = current['experience']['questions'][0]['state']
        self.assertEqual(queued['kind'], 'reply_queued')
        self.assertEqual(next(message for message in current['messages'] if message['id'] == queued['message_id'])
                         ['delivery']['kind'], 'pending')
        self.f.release.set()
        done = self.c.wait_finished(self.sid)
        state = done['experience']['questions'][0]['state']
        self.assertEqual(state['kind'], 'batch_answered')
        self.assertEqual(state['message_id'], queued['message_id'])
        self.assertEqual(len(done['runs']), 1)
        self.assertTrue(any('answer_to_pending_question' in str(message.get('content'))
                            for message in self.f.requests[-1]['messages']))

    def test_restart_closes_pending_questions_without_replaying(self):
        self.f.mode='question';self.start()
        question=wait_for(lambda:next(iter(self.c.snapshot(self.sid)['experience']['questions']),None))
        count=len(self.f.requests);self.f.stop();self.f.launch();self.c=self.f.client
        snapshot=self.c.snapshot(self.sid)
        self.assertEqual(snapshot['experience']['questions'][0]['state']['kind'],'cancelled')
        self.error(f'/api/sessions/{self.sid}/questions/{question["id"]}',{'answer':'late'},'PUT','QuestionClosed')
        self.assertEqual(len(self.f.requests),count)

    def test_readonly_child_does_not_take_project_writer_gate(self):
        self.f.mode='hold'
        child=self.c.call(f'/api/sessions/{self.sid}/tasks',{'prompt':'readonly while parent starts','title':'child'})
        wait_for(lambda:self.c.snapshot(child['id'])['runs'])
        run=self.start('parent may work while child reads')
        self.c.call(f'/api/runs/{run}/stop',{})
        self.c.wait_finished(self.sid);self.c.wait_finished(child['id'])

    def test_parent_stop_cancels_child_and_reference_retry_is_immutable(self):
        self.f.mode='hold';mid=identity();text='read @file("folder/data.txt")'
        run=self.c.call(f'/api/sessions/{self.sid}/runs',{'client_message_id':mid,'text':text})['run_id']
        self.assertTrue(self.f.at_final.wait(5))
        (self.f.project/'folder'/'data.txt').unlink()
        self.assertEqual(self.c.call(f'/api/sessions/{self.sid}/runs',{'client_message_id':mid,'text':text})['run_id'],run)
        child=self.c.call(f'/api/sessions/{self.sid}/tasks',{'prompt':'hold child','title':'child'})
        wait_for(lambda:self.c.snapshot(child['id'])['runs'])
        self.c.call(f'/api/runs/{run}/stop',{})
        self.assertEqual(self.c.wait_finished(self.sid)['runs'][-1]['state']['outcome'],'cancelled')
        self.assertEqual(self.c.wait_finished(child['id'])['runs'][-1]['state']['outcome'],'cancelled')
        self.assertFalse(self.c.snapshot(self.sid)['read_references'])

    def test_slash_completion_and_inline_queue(self):
        from playwright.sync_api import expect, sync_playwright

        png = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aCZkAAAAASUVORK5CYII='
        image_id, file_id = identity(), identity()
        for attachment_id, name, encoded in (
            (image_id, 'proof.png', png),
            (file_id, 'note.txt', base64.b64encode(b'durable file').decode()),
        ):
            self.c.call(f'/api/sessions/{self.sid}/attachments', {
                'id': attachment_id, 'name': name, 'data': encoded,
            })
        self.f.mode = 'hold'
        self.start('Hold while testing the queue')
        self.assertTrue(self.f.at_final.wait(5))

        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            page = browser.new_page(viewport={'width': 1440, 'height': 980})
            errors = []
            page.on('pageerror', lambda error: errors.append(str(error)))
            page.goto(self.c.url)
            draft = page.locator('#draft[contenteditable=true]')
            commands = page.get_by_role('listbox', name='命令候选')
            page.get_by_role('button', name='添加文件或调用指令').click()
            expect(commands.get_by_role('option', name='添加文件或图片')).to_be_visible()
            page.keyboard.press('Escape')
            expect(commands).to_be_hidden()
            for key in ('Shift+Tab', 'Escape'):
                draft.fill('/files')
                expect(commands).to_be_visible()
                draft.press(key)
                expect(commands).to_be_hidden()
                expect(draft).to_be_focused()
                expect(draft).to_have_text('/files')
            for key in ('Tab', 'Enter'):
                draft.fill('/files')
                expect(commands.get_by_role('option')).to_have_count(1)
                draft.press(key)
                expect(commands).to_be_hidden()
                expect(draft).to_have_text('')
                expect(page.locator('.howhow-file-browser')).to_be_visible()
            draft.fill('/no-such-command')
            expect(commands).to_be_visible()
            draft.press('Tab')
            expect(commands).to_be_hidden()
            expect(draft).not_to_be_focused()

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
