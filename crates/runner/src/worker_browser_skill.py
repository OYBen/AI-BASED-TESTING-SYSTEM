"""Worker Agent browser execution & login precondition skill (isolated, zero credential leakage)."""
import sys, json, hashlib, os, uuid
from urllib.parse import urlsplit, parse_qs

def tasks(page, task, checks, list_url=None):
    search = page.locator("#test-task-query")
    row = page.locator(f'table [data-action="platform_task"][data-value="{task}"]').first
    events = []
    page.on("pageerror", lambda _: events.append("page_error"))
    def track(response):
        if response.status < 400:
            return
        u = urlsplit(response.url)
        path = "/".join(
            part if part in (
                "workbench","v1","tasks","projects","auth","session","summary","delegations","favicon.ico",
                "content","workspaces","reports","agent-log","context","insights","evolution","entries",
                "operations","evidence","cases","current","agents","task-control","preview","direct",
                "agent-observations","account","requests","pending","runtime-assists","test-identities"
            ) else "*" for part in u.path.split("/") if part
        )
        events.append(dict(http=response.status, kind=response.request.resource_type, path=path[:100]))
    page.on("response", track)
    salt = uuid.uuid4().hex
    def facts(name):
        order = page.locator(".task-created-sort").first
        current = search.input_value(timeout=1200) if search.is_visible() else None
        result = dict(
            route=urlsplit(page.url).fragment.split("?")[0] if urlsplit(page.url).fragment in ("tasks", "task") else "other",
            errors=list(events[-5:]),
            visible_alerts=page.locator('[role="alert"]:visible').count(),
            task_count=page.locator('table [data-action="platform_task"]:visible').count(),
            parent_visible=row.is_visible(),
            filter="not_visible" if current is None else "cleared" if current == "" else "parent_id" if current == "#" + str(task) else "no_match_probe",
        )
        events.clear()
        if order.is_visible():
            result["order"] = order.locator("xpath=ancestor::th").get_attribute("aria-sort", timeout=1500)
            rows = page.locator('table [data-action="platform_task"]:visible').evaluate_all(
                """buttons=>buttons.map(b=>{const tr=b.closest("tr");return tr&&tr.cells[4]?[b.dataset.value,tr.cells[4].innerText]:null;}).filter(Boolean)"""
            )
            if rows:
                import re
                times = [tuple(map(int, re.findall(r"[0-9]+", r[1]))) for r in rows]
                keys = [hashlib.sha256((salt + r[0]).encode()).hexdigest()[:10] for r in rows]
                result.update(
                    first=keys[0],
                    last=keys[-1],
                    row_sequence=hashlib.sha256(",".join(keys).encode()).hexdigest()[:16],
                    actual_time_order="unknown" if any(len(t) != 6 for t in times)
                    else "equal" if len(set(times)) == 1
                    else "ascending" if times == sorted(times)
                    else "descending" if times == sorted(times, reverse=True)
                    else "mixed",
                )
        if result["route"] == "task":
            header = page.locator("#direct-header .task-page-main").first
            result["detail"] = header.evaluate(
                """(h,t)=>{
                    const meta=(h.querySelector('.task-meta')?.innerText||'').trim();
                    const code='TSK-'+String(t).padStart(4,'0');
                    const matches=meta==='任务 #'+t||meta.includes(code)||meta.includes('#'+t);
                    return {
                        matches_parent:matches,
                        has_title:!!h.querySelector('h1')?.innerText.trim(),
                        status_present:[...h.querySelectorAll('dt')].some(d=>d.innerText==='任务状态'&&!!d.nextElementSibling?.innerText.trim()),
                        objective_section:!!document.querySelector('#task-detail-content')
                    };
                }""",
                task,
            )
        if name in ("empty", "search_parent"):
            result["submit"] = "Enter"
        if name == "empty" and page.get_by_text("当前工作空间没有符合搜索条件的任务。", exact=True).first.is_visible():
            result["message"] = "当前工作空间没有符合搜索条件的任务。"
        if name == "open_detail":
            result["status_heading"] = page.locator("#direct-header").get_by_text("任务状态", exact=True).first.is_visible()
        return result

    scenarios = []
    target = sys.argv[1]
    entry_list_url = list_url or target
    for req in json.loads(os.environ.pop("SPECUS_BROWSER_STEPS", "[]")):
        entries = []
        scenarios.append(dict(key=req["key"], events=entries))
        for index, a in enumerate(req["actions"]):
            event = dict(action=a, ok=False)
            entries.append(event)
            try:
                if index == 0:
                    start_on_detail = a == "observe_detail" and urlsplit(target).fragment == "task"
                    start_url = target if start_on_detail else entry_list_url
                    if page.url != start_url:
                        page.goto(start_url)
                    page.reload()
                    if start_on_detail:
                        page.locator("#direct-header .task-page-main").first.wait_for()
                    else:
                        search.wait_for()
                        page.locator(".task-created-sort").first.wait_for()
                event["before"] = facts("")
                if a == "observe_list":
                    search.wait_for()
                elif a == "sort_created":
                    page.locator(".task-created-sort").first.click()
                elif a in ("search_task", "search_missing"):
                    search.fill("#" + str(task) if a == "search_task" else "probe-" + uuid.uuid4().hex)
                    search.press("Enter")
                    if a == "search_task":
                        row.wait_for()
                    else:
                        page.get_by_text("当前工作空间没有符合搜索条件的任务。", exact=True).first.wait_for()
                elif a == "inspect_controls":
                    buttons = page.locator('[data-action="platform_task_lifecycle"]:visible')
                    event["controls"] = [x for x in buttons.all_inner_texts() if x in ("暂停", "恢复", "取消", "停止")]
                elif a in ("open_detail", "observe_detail"):
                    if a == "open_detail":
                        row.click()
                    page.wait_for_url(lambda url: urlsplit(url).fragment == "task")
                    page.locator("#direct-header").get_by_text("任务状态", exact=True).first.wait_for()
                elif a == "clear_filter":
                    page.locator('[data-action="platform_clear_task_search"]').first.click()
                    page.locator('table [data-action="platform_task"]:visible').first.wait_for()
                elif a == "back":
                    if urlsplit(page.url).fragment != "task":
                        raise ValueError()
                    page.go_back()
                    search.wait_for()
                elif a == "refresh":
                    page.reload()
                    (search if urlsplit(page.url).fragment == "tasks" else page.locator("#direct-header")).wait_for()
                else:
                    raise ValueError()
                page.wait_for_timeout(550)
                event["after"] = facts({"search_missing": "empty", "search_task": "search_parent", "observe_detail": "open_detail"}.get(a, a))
                event["ok"] = True
            except Exception as e:
                event["error_type"] = type(e).__name__
                break
    return scenarios


def execute_worker_skill():
    from playwright.sync_api import sync_playwright
    target = sys.argv[1]
    base = urlsplit(target)
    grant = json.loads(os.environ.pop("SPECUS_BROWSER_INTERACTIVE", "null"))
    step_logs = []

    def log_step(step, ok, detail):
        step_logs.append(dict(step=step, ok=bool(ok), detail=str(detail)[:240]))

    # One-shot credential handoff delegated by Leader Agent via Runner sandbox stdin (never argv/env/logs).
    stdin_raw = ""
    try:
        if not sys.stdin.isatty():
            stdin_raw = sys.stdin.read().strip()
    except Exception:
        stdin_raw = ""
    lease = json.loads(stdin_raw) if stdin_raw else None
    autofill = dict(lease) if isinstance(lease, dict) and lease.get("mode") == "password" else None
    if isinstance(lease, dict):
        lease.pop("password", None)
        lease.pop("username", None)
    if not grant and isinstance(lease, dict) and lease.get("mode") == "manual_takeover":
        grant = {"task_id": lease.get("root_task_id") or 0}
    origin = base.scheme + "://" + base.netloc
    headers = {"Origin": origin, "X-Workbench-Request": "1"}
    signed = False
    login_mode = "interactive" if grant else "autofill" if autofill else None
    handoff_alias = str((lease or {}).get("alias") or "").strip()
    qs = parse_qs(base.query)
    ws_param = (qs.get("workspace") or [""])[0]
    list_url = f"{origin}{base.path}?workspace={ws_param}#tasks" if ws_param else f"{origin}{base.path}#tasks"
    url_task_raw = (qs.get("task") or [""])[0]
    url_task_id = int(url_task_raw) if url_task_raw.isdigit() else 0
    root_task_id = int((grant or {}).get("task_id") or (lease or {}).get("root_task_id") or 0)
    target_task_id = url_task_id or root_task_id

    with sync_playwright() as pw:
        browser = pw.chromium.launch(channel="chrome", headless=not grant)
        try:
            ctx = browser.new_context(service_workers="block", accept_downloads=False)
            def guard(route):
                r = route.request
                u = urlsplit(r.url)
                # CRITICAL FIX: check immutable `login_mode == "autofill"`, NOT `autofill` dict which is cleared before click!
                if (grant or login_mode == "autofill") and not signed and r.method == "POST" and r.url == origin + "/v1/workbench/auth/login":
                    return route.continue_()
                if r.method != "GET" or u.netloc != base.netloc or u.scheme != base.scheme:
                    return route.abort()
                if r.resource_type == "document" and u.path == base.path and parse_qs(u.query).get("workspace") == parse_qs(base.query).get("workspace"):
                    return route.continue_()
                if r.resource_type in ("script", "stylesheet", "image", "font") and u.path.startswith("/workbench/"):
                    return route.continue_()
                if r.resource_type in ("xhr", "fetch") and u.path.startswith("/v1/workbench/"):
                    return route.continue_()
                return route.abort()
            ctx.route("**/*", guard)
            ctx.route_web_socket("**/*", lambda ws: ws.close())
            page = ctx.new_page()

            def wait_logged_in(timeout_ms):
                if base.fragment == "task":
                    page.locator("#direct-header .task-page-main, #test-task-query").first.wait_for(timeout=timeout_ms)
                elif base.fragment == "tasks":
                    page.locator("#test-task-query").wait_for(timeout=timeout_ms)
                else:
                    page.locator("#workbench-main :is(#shadow-panel, #av-grid, .ev-tabs, .walk-metrics, .summary-page, table, .card):visible").first.wait_for(timeout=timeout_ms)

            if grant:
                log_step("open_target", True, "打开目标工作台并等待人工接管登录")
                page.goto(target, timeout=15000)
                page.locator('input[type=password]:visible').first.wait_for(timeout=15000)
                page.bring_to_front()
                print(json.dumps({"phase": "login_required"}), flush=True)
                wait_logged_in(0)
                signed = True
                log_step("worker_login", True, "人工接管登录完成并进入已认证工作台")
                print(json.dumps({"phase": "login_complete"}), flush=True)
            elif autofill:
                try:
                    who = f"「{handoff_alias}」" if handoff_alias else "受权测试账号"
                    log_step("open_target", True, f"打开目标工作台，准备使用 Leader 交接的{who}执行登录前置动作")
                    page.goto(target, timeout=15000)
                    pw_input = page.locator('input[type=password]:visible').first
                    pw_input.wait_for(timeout=12000)
                    user_input = page.locator('input[name="username"]:visible, input[autocomplete="username"]:visible, input[type="text"]:visible').first
                    user_input.fill(str(autofill.get("username", "")))
                    pw_input.fill(str(autofill.get("password", "")))
                    autofill.clear()
                    page.locator('button[type="submit"]:visible').first.click()
                    wait_logged_in(12000)
                    signed = True
                    log_step("worker_login", True, f"Worker 技能使用{who}完成登录前置验证并进入目标工作台")
                    print(json.dumps({"phase": "login_verified"}), flush=True)
                except Exception as exc:
                    if autofill:
                        autofill.clear()
                    log_step("worker_login", False, f"Worker 技能登录前置验证失败（{type(exc).__name__}）")
                    print(json.dumps({"phase": "login_failed"}), flush=True)
            else:
                log_step("open_target", True, "以未登录隔离态访问目标工作台页面")

            page.set_default_timeout(7000)
            checks = []
            for step in ("load", "reload"):
                resp = page.goto(target) if step == "load" and page.url != target else page.reload()
                if signed:
                    wait_logged_in(7000)
                if resp is None:
                    resp = page.reload()
                page.wait_for_timeout(700)
                login = page.locator('input[type=password]:visible').count() > 0
                if base.fragment == "task":
                    listing = page.locator('#direct-header .task-page-main:visible').count() > 0 and page.url == target
                elif base.fragment == "tasks":
                    listing = page.locator('table:visible').count() > 0 and page.url == target
                else:
                    listing = (not login) and page.locator('#workbench-main :is(#shadow-panel, #av-grid, .ev-tabs, .walk-metrics, .summary-page, table, .card):visible').count() > 0 and page.url == target
                checks.append(dict(
                    step=step,
                    status=resp.status,
                    login=login,
                    table_visible=listing,
                    page_digest=hashlib.sha256(resp.body()).hexdigest(),
                    route_preserved=page.url == target,
                ))
            log_step(
                "explore_checks",
                not any(x["login"] for x in checks),
                "命中登录页，无法执行登录后检查" if any(x["login"] for x in checks)
                else f"完成 load/reload 页面观测（路由保持={all(x['route_preserved'] for x in checks)}，主体可见={all(x['table_visible'] for x in checks)}）",
            )
            if signed and not any(x["login"] for x in checks) and base.fragment in ("tasks", "task"):
                has_steps = bool(json.loads(os.environ.get("SPECUS_BROWSER_STEPS", "[]")))
                if base.fragment == "tasks" or has_steps:
                    page.set_default_timeout(5000)
                    scenarios = tasks(page, target_task_id, checks, list_url=list_url)
                    log_step("authenticated_scenarios", True, f"完成 {len(scenarios)} 组登录后场景检查")
                    return dict(
                        observed=True,
                        authenticated=True,
                        auth_mode=login_mode,
                        facts_version=2,
                        scenarios=scenarios,
                        checks=checks,
                        step_logs=step_logs,
                        reason="read_only_partial",
                        uncovered=["mutation", "cross_role"],
                    )
                return dict(
                    observed=True,
                    authenticated=True,
                    auth_mode=login_mode,
                    facts_version=2,
                    scenarios=[],
                    checks=checks,
                    step_logs=step_logs,
                    reason="read_only_partial" if all(x["table_visible"] for x in checks) else "task_detail_not_visible",
                    uncovered=["mutation", "cross_role"],
                )
            if signed and not any(x["login"] for x in checks):
                if base.fragment == "evolution":
                    tabs = [t.strip() for t in page.locator(".ev-tabs .nav-link:visible").all_inner_texts() if t.strip()]
                    if tabs:
                        log_step("evolution_observe", True, f"已进入持续改进页面，可见页签：{' / '.join(tabs[:7])}")
                return dict(
                    observed=True,
                    authenticated=True,
                    auth_mode=login_mode,
                    facts_version=2,
                    scenarios=[],
                    checks=checks,
                    step_logs=step_logs,
                    reason="read_only_partial" if all(x["table_visible"] for x in checks) else "page_content_not_visible",
                    uncovered=["mutation", "cross_role"],
                )
            return dict(
                observed=True,
                checks=checks,
                step_logs=step_logs,
                reason="login_required" if any(x["login"] for x in checks)
                else "read_only_partial" if all(x["table_visible"] for x in checks)
                else "task_list_not_visible",
                uncovered=["authenticated_actions", "mutation", "permissions"],
            )
        finally:
            if signed or grant:
                try:
                    ctx.request.post(origin + "/v1/workbench/auth/logout", headers=headers, max_redirects=0, timeout=4000)
                except Exception:
                    pass
            browser.close()

try:
    result = execute_worker_skill()
except ImportError:
    result = dict(observed=False, reason="playwright_unavailable", step_logs=[dict(step="init", ok=False, detail="Playwright 不可用")])
except Exception as e:
    result = dict(observed=False, reason="browser_error", error_type=type(e).__name__, step_logs=[dict(step="runtime", ok=False, detail=f"浏览器技能异常：{type(e).__name__}")])
print(json.dumps(result, ensure_ascii=False), flush=True)
