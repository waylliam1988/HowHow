"""Real Edge interaction checks against Rust HTTP and an isolated streaming fixture."""

import json
import time
import uuid
from pathlib import Path

from playwright.sync_api import expect, sync_playwright

from acceptance import HttpAcceptance, MockModel


def check_startup_recovery(browser, url, sid):
    page = browser.new_page(viewport={"width": 390, "height": 900}, color_scheme="dark")
    try:
        draft = {"text": "保留的本机草稿", "restored_ids": [], "submission": None}
        page.add_init_script(f"""
            if (!sessionStorage.getItem('seeded-startup-test')) {{
                sessionStorage.setItem('seeded-startup-test', 'true');
                localStorage.setItem('howhow.last-session', {json.dumps(sid)});
                localStorage.setItem('howhow.draft.' + {json.dumps(sid)},
                    JSON.stringify({json.dumps(draft)}));
            }}
        """)
        # Send a stale credential once so the real Rust service rejects bootstrap.
        with page.expect_response("**/api/bootstrap") as response:
            page.route("**/api/bootstrap", lambda route: route.continue_(
                headers={**route.request.headers, "x-howhow-token": "stale"}), times=1)
            page.goto(url)
        assert response.value.status == 401
        error = page.locator("#startup-error")
        expect(error.get_by_role("alert")).to_contain_text("操作者认证失效")
        expect(page.locator("#draft")).to_have_attribute("contenteditable", "false")
        expect(page.locator("#send")).to_be_disabled()
        expect(page.locator('#send svg[data-icon="primary-send"]')).to_be_visible()
        error.get_by_role("button", name="刷新页面").click()
        expect(error).to_be_hidden()
        expect(page.locator("#draft")).to_have_attribute("contenteditable", "true")
        expect(page.locator("#draft")).to_have_text(draft["text"])
    finally:
        page.close()


def main():
    HttpAcceptance.setUpClass()
    try:
        client = HttpAcceptance.client
        # This interaction fixture deliberately streams a long transcript; context is tested separately.
        connection = client.call('/api/bootstrap')['connection']
        client.call('/api/connection', {**connection, 'context_capacity': 32768, 'input_limit': 16384}, 'PUT')
        (HttpAcceptance.project / "sample.rs").write_text("\n".join(f'// 第 {index} 行\nlet value_{index} = {index};' for index in range(40)), encoding="utf-8")
        sid = client.call("/api/sessions", {"project": str(HttpAcceptance.project)})["id"]
        MockModel.requests.clear()
        MockModel.release.clear()
        MockModel.first_request.clear()
        MockModel.mode = "browser"
        checks = []
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel="msedge", headless=True)
            check_startup_recovery(browser, client.url, sid)
            checks.append({"check": "启动 401 时保留发送图标，刷新后恢复对话与草稿"})
            context = browser.new_context(viewport={"width": 1440, "height": 1000}, device_scale_factor=1, color_scheme="light")
            context.add_init_script(f"""
                if (!localStorage.getItem('howhow.last-session')) {{
                    localStorage.setItem('howhow.last-session', {json.dumps(sid)});
                }}
            """)
            page = context.new_page()
            errors = []
            page.on("pageerror", lambda error: errors.append(str(error)))
            page.goto(client.url)
            page.wait_for_function("() => document.querySelector('#draft').contentEditable === 'true'")
            assert page.title() == 'HowHow'
            assert page.locator("#compact").count() == 0
            draft = page.locator("#draft")
            draft.fill("请读取 sample.rs，并继续当前任务。")
            page.get_by_role("button", name="发送", exact=True).click()
            page.wait_for_selector("#timeline pre code span[style]")
            page.wait_for_function("() => document.querySelector('#draft').innerText === ''")
            snapshot = client.snapshot(sid)
            run = snapshot["runs"][-1]["id"]
            running_icon = page.locator(f'.workspace-sessionRow[data-session-id="{sid}"] .command-state-ring')
            initial_icon = running_icon.element_handle()
            scroller = page.locator("#scroller")
            scroller.evaluate("e=>{e.dispatchEvent(new WheelEvent('wheel',{deltaY:-500,bubbles:true}));e.scrollTop=100;e.dispatchEvent(new Event('scroll'));}")
            page.wait_for_timeout(100)
            top = scroller.evaluate("e=>e.scrollTop")
            draft.fill("正在编辑的已有草稿\n" * 16)
            draft.focus()
            page.wait_for_timeout(150)
            assert abs(scroller.evaluate("e=>e.scrollTop") - top) <= 2, "输入长高时抢走了上滚阅读位置"
            page.wait_for_function("() => !document.querySelector('#to-bottom').hidden")
            metrics = page.evaluate("""() => ({button:document.querySelector('#to-bottom').getBoundingClientRect().bottom,
                composer:document.querySelector('[data-composer-card]').getBoundingClientRect().top,
                variable:parseFloat(getComputedStyle(document.querySelector('#scroller')).getPropertyValue('--howhow-composer-height')),
                actual:document.querySelector('#composer-seat').getBoundingClientRect().height})""")
            assert abs(metrics["variable"] - metrics["actual"]) < 1
            assert metrics["button"] <= metrics["composer"] + 1
            checks.append({"check": "上滚阅读与多行输入不抢滚动，按钮跟随 composer", "metrics": metrics})
            original_draft = draft.inner_text()
            selection = page.evaluate("() => ({offset:getSelection().focusOffset,text:getSelection().focusNode?.textContent})")
            withdrawn = str(uuid.uuid4())
            client.call(f"/api/runs/{run}/steering", {"client_message_id": withdrawn, "text": "待撤回的原文"})
            page.wait_for_selector(".pending-caption button")
            assert initial_icon.evaluate("node => node.isConnected"), "session updates must keep the running icon mounted"
            assert draft.inner_text() == original_draft
            assert selection == page.evaluate("() => ({offset:getSelection().focusOffset,text:getSelection().focusNode?.textContent})")
            checks.append({"check": "SSE 更新保留草稿 DOM、焦点与选区"})
            page.get_by_role("button", name="撤回到草稿", exact=True).click()
            page.wait_for_function("() => document.querySelector('#draft').innerText.includes('待撤回的原文')")
            assert draft.inner_text() == original_draft + "\n\n待撤回的原文"
            assert page.locator("#timeline").get_by_text("待撤回的原文", exact=True).count() == 0
            restored_text = draft.inner_text()
            client.call(f"/api/runs/{run}/steering/{withdrawn}/withdraw", {}, "POST")
            page.wait_for_timeout(80)
            assert draft.inner_text() == restored_text
            checks.append({"check": "Pending 撤回追加到已有草稿，移除聊天气泡，重复响应不重复追加"})
            retry = str(uuid.uuid4())
            client.call(f"/api/runs/{run}/steering", {"client_message_id": retry, "text": "恢复失败后重试"})
            recovery_route = f"**/restore-draft/{retry}"
            page.route(recovery_route, lambda route: route.fulfill(
                status=503, json={"error": {"message": "模拟草稿恢复失败"}},
            ))
            page.get_by_role("button", name="撤回到草稿", exact=True).click()
            page.get_by_text("恢复草稿失败，原消息仍可查看并再次恢复：模拟草稿恢复失败", exact=True).first.wait_for()
            assert draft.inner_text() == restored_text
            page.unroute(recovery_route)
            page.get_by_role("button", name="放回草稿", exact=True).click()
            page.wait_for_function("() => document.querySelector('#draft').innerText.endsWith('恢复失败后重试')")
            assert page.locator("#timeline").get_by_text("恢复失败后重试", exact=True).count() == 0
            restored_text += "\n\n恢复失败后重试"
            reason = page.locator(".reasoning-root [data-disclosure-row]").first
            reason.click()
            page.mouse.move(0, 0)
            assert page.locator(".reasoning-summary").first.is_hidden()
            checks.append({"check": "思考展开即时隐藏折叠摘要"})
            order_before = page.locator("#timeline > .chat-flowItem").evaluate_all("es=>es.map(e=>e.dataset.tool??(e.classList.contains('reasoning-root')?'reasoning':'text'))")
            page.reload()
            page.wait_for_selector(".reasoning-root[data-expanded]")
            page.wait_for_selector("#timeline pre code span[style]")
            assert draft.inner_text() == restored_text
            assert page.locator("#timeline").get_by_text("待撤回的原文", exact=True).count() == 0
            assert page.locator("#timeline > .chat-flowItem").evaluate_all("es=>es.map(e=>e.dataset.tool??(e.classList.contains('reasoning-root')?'reasoning':'text'))") == order_before
            checks.append({"check": "流式中 F5 保留交错顺序、已展开思考、高亮和草稿"})
            included = str(uuid.uuid4())
            client.call(f"/api/runs/{run}/steering", {"client_message_id": included, "text": "这条补充应带入下一步"})
            MockModel.release.set()
            final = client.wait_finished(sid)
            page.wait_for_selector(".row-root[data-state='ok']")
            expect(running_icon).to_have_count(0)
            checks.append({"check": "生成中保留同一个侧栏旋转图标，结束后移除"})
            assert next(message for message in final["messages"] if message["id"] == withdrawn)["delivery"]["kind"] == "withdrawn"
            assert next(message for message in final["messages"] if message["id"] == included)["delivery"] == {"kind": "included", "step": 2}, final['runs'][-1]
            assert "这条补充应带入下一步" in json.dumps(MockModel.requests[-1], ensure_ascii=False)
            assert "待撤回的原文" not in json.dumps(MockModel.requests[-1], ensure_ascii=False)
            tool = page.locator(".row-root[data-tool='read_file'] [data-disclosure-row]").first
            tool.click()
            page.wait_for_selector("[data-read] .read-content span[style]")
            content = page.locator("[data-read]").first.locator(".read-content")
            lines = content.all_text_contents()
            page.reload()
            page.wait_for_selector(".row-root[data-expanded] [data-read] .read-content span[style]")
            assert content.all_text_contents() == lines
            assert draft.inner_text() == restored_text
            checks.append({"check": "结束后 F5 保留读取结果正文、工具展开状态和高亮"})
            turn = page.locator('[data-turn-process]').first
            # Keep a turn with interleaved user input open so folding
            # cannot hide the conversation around the included steering.
            assert turn.is_disabled()
            assert turn.get_attribute('aria-expanded') == 'true'
            assert turn.locator('svg').get_attribute('hidden') is not None
            assert page.locator('.row-root[data-tool="read_file"]').first.is_visible()
            assert page.locator('.reasoning-root').first.is_visible()
            assert page.locator('.assistant-root').last.is_visible()
            page.reload()
            page.wait_for_selector('[data-turn-process][aria-expanded="true"]:disabled')
            page.wait_for_selector('.row-root[data-expanded] [data-read] .read-content span[style]')
            assert draft.inner_text() == restored_text
            checks.append({"check": "Included 插话所在轮保持展开；F5 保留行内展开、高亮与草稿"})
            assert not errors, errors
            browser.close()
        evidence = {"checks": checks, "errors": errors, "outcome": "passed"}
        print(json.dumps(evidence, ensure_ascii=False, indent=2))
    finally:
        MockModel.release.set()
        HttpAcceptance.tearDownClass()


if __name__ == "__main__":
    main()
