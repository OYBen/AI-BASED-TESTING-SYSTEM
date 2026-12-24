"""Read-only browser adapter. JSONL/stdin, private context, opaque visible element references."""
import sys, json, hashlib, re, os
from urllib.parse import urlsplit,parse_qs
from playwright.sync_api import sync_playwright

def run(pw):
    initial=json.loads(sys.stdin.readline())
    url=initial["target"]
    scope=urlsplit(url)
    origin=scope.scheme+'://'+scope.netloc
    if scope.scheme not in ('https','http') or scope.username or scope.password:raise ValueError()
    lease=initial.pop('lease')
    # Host configuration, never an endpoint chosen by a model.
    auth=initial.get('auth') or {}
    allowed=auth.get('origin')==origin and lease.get('mode')=='password'
    browser=pw.chromium.launch(channel='chrome',headless=True)
    ctx=browser.new_context(service_workers='block',accept_downloads=False)
    page=ctx.new_page()
    page.set_default_timeout(4500)
    inflight=set()
    def track(req):
        if req.resource_type in ('xhr','fetch'):inflight.add(req)
    page.on('request',track)
    page.on('requestfinished',lambda req:inflight.discard(req))
    page.on('requestfailed',lambda req:inflight.discard(req))
    def settle():
        for _ in range(40):
            page.wait_for_timeout(100)
            if not inflight:break
    request_errors=[]
    navigations=[]
    attempted=False
    submitting=False
    def guard(route):
        req=route.request
        u=urlsplit(req.url)
        if u.scheme!=scope.scheme or u.netloc!=scope.netloc or req.redirected_from and req.method!='GET':return route.abort()
        if submitting and allowed and req.method=='POST' and req.url==origin+auth['session_path']:
            return route.continue_()
        if req.method!='GET' or req.resource_type not in ('document','xhr','fetch','script','stylesheet','font','image'):return route.abort()
        if req.resource_type=='document' and (u.path!=scope.path or u.query!=scope.query):return route.abort()
        return route.continue_()
    ctx.route('**/*',guard)
    ctx.route_web_socket('**/*',lambda ws:ws.close())
    def observe(r):
        if r.request.resource_type=='document' and r.request.frame==page.main_frame:
            navigations.append(r.status)
        elif r.status>=400:
            request_errors.append(dict(resource=r.request.resource_type,status=r.status))
    page.on("response",observe)
    page.on("dialog",lambda d:d.dismiss())
    page.on("popup",lambda p:p.close())
    refs={}
    def sanitize(text):
        for k in ('username','password'):
            if lease.get(k):text=text.replace(lease[k],'[redacted]')
        return re.sub(r'https?://\S+|\b[\w.-]+@[\w.-]+\b|[\w-]{22,}|\b\d{9,}\b','…',text)
    position_js="""e=>{
                    const r=(e.closest('tr,li,article')||e).getBoundingClientRect();
                    let p=e.parentElement;
                    while(p && p.scrollHeight<=p.clientHeight)p=p.parentElement;
                    return [Math.round(r.left),Math.round(r.top),Math.round(scrollY),p?p.scrollTop:0]
                }"""
    def snapshot():
        page.wait_for_timeout(850)
        settle()
        if urlsplit(page.url).netloc!=scope.netloc:raise ValueError()
        login=page.locator('input[type=password]:visible').count()>0
        area=page.locator("main:visible,[role=main]:visible").last
        modal=page.locator('dialog:visible,[role=dialog]:visible').last
        if modal.count():area=modal
        if not area.count():area=page.locator('body')
        text=sanitize(area.inner_text())[:3200] if not login else ''
        refs.clear()
        contexts={}
        controls=[]
        positions={}
        if not login:
            for el in area.locator('button:visible,[role=tab]:visible,[role=button]:visible,summary:visible,a[href]:visible').all()[:70]:
                if not el.is_enabled() or el.evaluate("e=>!!e.form || !!e.closest('[contenteditable=true]')"):continue
                name=sanitize(el.inner_text().strip() or el.get_attribute('aria-label') or '')[:55]
                if not name:continue
                href=el.get_attribute('href')
                if href and not (href.startswith('#') or href.startswith('?')):continue
                refs[len(refs)+1]=(el,name,None)
                controls.append(name)
                positions[str(len(refs))]=el.evaluate(position_js)
                near=el.evaluate("""e=>e.closest("article,tr,li")?.innerText?.slice(0,85)||''""")
                if near:contexts[str(len(refs))]=sanitize(near)
            for el in area.locator('input[type=search]:visible:enabled,input[role=searchbox]:visible:enabled,[role=search] input[type=text]:visible:enabled').all()[:4]:
                if el.is_editable() and not el.evaluate("e=>e.type==='password'||e.autocomplete==='username'"):
                    title=sanitize(el.get_attribute('aria-label') or el.get_attribute('placeholder') or 'filter')[:40]
                    for value in ('filter','clear'):
                        refs[len(refs)+1]=(el,title,value)
                        controls.append(f"{title} / {value} (local input)")
            for el in area.locator('select:visible:enabled').all()[:8]:
                if el.evaluate("e=>!!e.form"):continue
                group=sanitize(el.get_attribute('aria-label') or "select")[:35]
                for idx,option in enumerate(el.locator('option').all()[:15]):
                    if option.is_disabled():continue
                    name=group+" / "+sanitize(option.inner_text().strip())[:45]
                    refs[len(refs)+1]=(el,name,idx)
                    controls.append(name)
        controls=[f"{x} [{i+1}]" if controls.count(x)>1 else x for i,x in enumerate(controls)]
        layout=area.evaluate("""e=>({width:innerWidth,height:innerHeight,documentWidth:document.documentElement.scrollWidth,contentWidth:e.scrollWidth,clientWidth:e.clientWidth,narrowText:Array.from(e.querySelectorAll('p,td,span,div')).filter(x=>x.childElementCount===0&&x.innerText.length>4&&x.offsetWidth>0&&x.offsetWidth<22&&x.offsetHeight>60).length})""")
        tables=[] if login else [sanitize(x.inner_text())[:420] for x in area.locator("table:visible").all()[:3]]
        data=dict(control_xy_pageY_scrollTop=positions,table_previews=tables,contexts=contexts,layout=layout,document_status=navigations[-1] if navigations else None,ready=not login and bool(text.strip()),login=login,can_auth=login and allowed and not attempted,
                  document=sanitize(text),controls=controls,subresource_errors=request_errors[-8:],url_sha256=hashlib.sha256(page.url.encode()).hexdigest(),
                  screenshot_sha256=hashlib.sha256(page.screenshot(timeout=5000)).hexdigest())
        request_errors.clear()
        return data
    try:
        resp=page.goto(url,wait_until='domcontentloaded')
        version=hashlib.sha256(resp.body()).hexdigest() if resp else None
        env=hashlib.sha256(json.dumps([version,browser.version,url]).encode()).hexdigest()
        pointer=None
        while True:
            result=snapshot()
            if pointer and not result["login"]:result["at_pointer_down"]=pointer
            pointer=None
            print(json.dumps(dict(artifact=result,environment=env)),flush=True)
            # Keep Playwright's routing callbacks live while the agent reasons.
            import threading, queue
            inbox=queue.Queue(maxsize=1)
            def receive():
                try: inbox.put(sys.stdin.readline())
                except Exception: inbox.put('')
            reader=threading.Thread(target=receive,daemon=True)
            reader.start()
            while reader.is_alive():
                page.wait_for_timeout(75)
            line=inbox.get()
            if not line:break
            op=json.loads(line)
            if op['operation']=='refresh':page.reload()
            elif op['operation']=='authenticate' and result['can_auth']:
                attempted=True
                if page.url!=url:raise ValueError()
                pwfield=page.locator('input[type=password]:visible')
                form=pwfield.locator('xpath=ancestor::form[1]')
                user=form.locator('input:visible:not([type=password]):not([type=checkbox]):not([type=radio])').first
                user.fill(lease['username'])
                pwfield.fill(lease['password'])
                submitting=True
                try:
                    pwfield.press('Enter')
                    page.wait_for_timeout(1250)
                finally:submitting=False
            elif op['operation']=='activate':
                settle()
                if inflight:continue
                el,name,index=refs[op['ref']]
                if not el.count() or not el.is_visible() or not el.is_enabled():continue
                if index in ('filter','clear'):
                    if not el.is_editable() or el.evaluate("e=>e.type==='password'||e.autocomplete==='username'"):raise ValueError()
                    if sanitize(el.get_attribute('aria-label') or el.get_attribute('placeholder') or 'filter')[:40]!=name:raise ValueError()
                    el.fill('' if index=='clear' else 'q'+env[:12])
                    continue
                if index is not None:
                    current=sanitize(el.get_attribute('aria-label') or "select")[:35]+" / "+sanitize(el.locator('option').nth(index).inner_text().strip())[:45]
                    if current!=name or el.evaluate("e=>!!e.form"):raise ValueError()
                    el.select_option(index=index)
                    continue
                if (sanitize(el.inner_text().strip() or el.get_attribute('aria-label') or '')[:55]!=name
                    or el.evaluate("e=>!!e.form || !!e.closest('[contenteditable=true]')")):continue
                # Sample after Playwright auto-scroll, immediately before handled click.
                anchor=el.evaluate_handle("""e=>{
                    const out={};
                    e.addEventListener('pointerdown',ev=>{
                      if(ev.isTrusted)out.pos=POSITION(e);
                    },{once:true,capture:true});
                    return out;
                }""".replace("POSITION","("+position_js+")"))
                try:
                    el.click()
                    try:
                        pos=anchor.evaluate("a=>a.pos")
                        if pos:pointer=dict(ref=op['ref'],xy_pageY_scrollTop=pos)
                    except Exception:pass # Navigation destroyed the previous document.
                finally:
                    try:anchor.dispose()
                    except Exception:pass
            else:raise ValueError()
    finally:
        if attempted and auth.get('logout_path'):
            try:ctx.request.post(origin+auth['logout_path'],headers={'Origin':origin,'X-Workbench-Request':'1'},max_redirects=0,timeout=4000)
            except Exception:pass
        ctx.close()
        browser.close()
try:
    with sync_playwright() as pw:run(pw)
except Exception as exc:
    print(json.dumps({"reason":type(exc).__name__}),flush=True)

