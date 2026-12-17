import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {createHash,randomBytes,randomUUID} from 'node:crypto';
import {mkdir,writeFile} from 'node:fs/promises';
import {join,resolve} from 'node:path';
import {DatabaseSync} from 'node:sqlite';
import {chromium} from 'playwright-core';

const dir=resolve(process.env.ABTS_SCOPE_EVIDENCE || 'artifacts/workbench-scopes/'+randomUUID());
const binary=resolve(process.env.ABTS_SMOKE_BIN_DIR || 'artifacts/self-service-build/debug',
  process.platform==='win32'?'coordinator.exe':'coordinator');
const privateValue=()=>randomBytes(32).toString('hex');
const sha=value=>createHash('sha256').update(value).digest('hex');
const admin=privateValue(),runner=privateValue(),inspector=privateValue(),intake=privateValue(),delivery=privateValue();
const dbPath=join(dir,'database.sqlite');
await mkdir(dir,{recursive:true});
const env=Object.fromEntries(Object.entries(process.env).filter(([key])=>!key.startsWith('COORDINATOR_')));
const child=spawn(binary,[],{windowsHide:true,env:{...env,COORDINATOR_ADDR:'127.0.0.1:0',
  COORDINATOR_DB:dbPath,COORDINATOR_EVIDENCE_DIR:join(dir,'evidence'),
  COORDINATOR_ENABLE_WORKBENCH:'1',COORDINATOR_ENABLE_WORKSPACE_DIRECT:'1',
  COORDINATOR_WORKSPACE_AUTH_ADMIN_TOKEN:admin,COORDINATOR_INTAKE_TOKEN:intake,
  COORDINATOR_RUNNER_TOKEN:runner,COORDINATOR_INSPECTOR_TOKEN:inspector,COORDINATOR_DELIVERY_TOKEN:delivery},stdio:['ignore','pipe','inherit']});
let browser;
const result={};
try {
  const base=await new Promise((ready,fail)=>{
    let stdout='';
    const timer=setTimeout(()=>fail(new Error('coordinator did not start')),12000);
    child.stdout.on('data',data=>{
      stdout+=data;
      const addr=stdout.match(/coordinator listening on (127\.0\.0\.1:\d+)/)?.[1];
      if(addr){clearTimeout(timer);ready('http://'+addr);}
    });
    child.once('exit',code=>{clearTimeout(timer);fail(new Error('coordinator exited '+code));});
    child.once('error',error=>{clearTimeout(timer);fail(error);});
  });
  async function request(expected,path,{page,token,body}={}) {
    const opts={method:body===undefined?'GET':'POST',headers:{
      ...(token?{Authorization:'Bearer '+token}:{}),
      ...(body===undefined?{}:{Origin:base,'X-Workbench-Request':'1','Content-Type':'application/json'})}};
    let response;
    if(page) response=await page.context().request.fetch(base+path,{...opts,data:body});
    else response=await fetch(base+path,{...opts,body:body===undefined?undefined:JSON.stringify(body)});
    const actual=typeof response.status==='function'?response.status():response.status;
    const raw=await response.text();
    assert.equal(actual,expected,path+(actual>=400 && actual!==expected?' '+raw:''));
    return actual>=400 || !raw?null:JSON.parse(raw);
  }
  const superPass=privateValue(),auth='/v1/workbench/auth',catalog='/v1/workbench/scope-admin';
  const credentials={};
  await request(204,'/v1/workbench/account-admin/superadmin/initialize',{token:admin,body:{password:superPass}});
  for(const name of ['reader','operator','auditor']) {
    const invited=await request(201,'/v1/workbench/account-admin/accounts',
      {token:admin,body:{username:name,principal_id:'scope-'+name,display_name:name,administrator:false}});
    credentials[name]=privateValue();
    await request(204,auth+'/activate',{body:{activation_code:invited.activation_code,password:credentials[name]}});
  }
  browser=await chromium.launch({headless:true,...(process.platform==='win32'?{channel:'chrome'}:{})});
  async function login(username,password,route='#workspaces') {
    const context=await browser.newContext({viewport:{width:1320,height:920}});
    const page=await context.newPage();
    page.setDefaultTimeout(8000);
    await page.goto(base+'/workbench'+route);
    await page.locator('#account-login').getByLabel('账号',{exact:true}).fill(username);
    await page.locator('#account-login').getByLabel('密码',{exact:true}).fill(password);
    await page.getByRole('button',{name:'登录',exact:true}).click();
    await page.locator('#actor').waitFor({state:'visible'});
    return page;
  }
  const click=(page,name)=>page.getByRole('button',{name,exact:true}).click();
  const screenshot=(page,name)=>page.screenshot({path:join(dir,name+'.png')});
  async function switchWorkspace(page,id) {
    await page.locator('#workspace-switch').click();
    await page.locator('#workspace-options [data-workspace="'+id+'"]').click();
  }
  const noScope=await login('reader',credentials.reader,'#task');
  await noScope.getByText('当前没有可浏览的工作空间。',{exact:true}).waitFor();
  await noScope.getByRole('heading',{name:'测试任务',level:1,exact:true}).waitFor();
  await noScope.getByText('当前范围没有可见任务。',{exact:true}).waitFor();
  assert.equal(await noScope.locator('#task-entry').isVisible(),false);
  await noScope.context().close();
  const superPage=await login('superadmin',superPass);
  const write=(page,status,path,body)=>request(status,path,{page,body});
  await superPage.locator('#account-menu summary').click();
  await superPage.getByRole('menuitem',{name:'系统管理',exact:true}).click();
  async function submit(page,path,name,status=204) {
    const pending=page.waitForResponse(response=>new URL(response.url()).pathname===path &&
      response.request().method()==='POST');
    await click(page,name);
    const response=await pending;
    assert.equal(response.status(),status,await response.text());
    return status===204?null:response.json();
  }
  const alpha='ui-alpha',beta='ui-beta',project='special';
  for(const [id,name] of [[alpha,'合成工作空间甲'],[beta,'合成工作空间乙']]) {
    await click(superPage,'创建工作空间');
    await superPage.getByLabel('标识',{exact:true}).fill(id);
    await superPage.getByLabel('名称',{exact:true}).fill(name);
    await superPage.getByLabel('组织 ID',{exact:true}).fill('synthetic-org');
    await submit(superPage,catalog,'保存');
    await superPage.getByRole('cell',{name,exact:true}).waitFor();
  }
  async function sidebarAdmin(label) {
    await superPage.locator('#sidebar-admin-toggle').click();
    await superPage.getByRole('navigation',{name:'系统管理菜单',exact:true}).getByRole('link',{name:label,exact:true}).click();
  }
  await sidebarAdmin('项目管理');
  await click(superPage,'创建项目');
  await superPage.getByLabel('所属工作空间',{exact:true}).selectOption(alpha);
  await superPage.getByLabel('标识',{exact:true}).fill(project);
  await superPage.getByLabel('名称',{exact:true}).fill('合成专项测试');
  await submit(superPage,catalog,'保存');
  await superPage.getByRole('cell',{name:'合成专项测试',exact:true}).waitFor();
  await screenshot(superPage,'系统管理-合成专项项目');
  await sidebarAdmin('成员与授权');
  await click(superPage,'分配授权');
  await superPage.getByLabel('授权范围',{exact:true}).selectOption(alpha);
  await superPage.getByLabel('项目 ID（工作空间级留空）',{exact:true}).fill(project);
  await superPage.getByLabel('成员主体 ID',{exact:true}).fill('scope-reader');
  await superPage.getByLabel('授权原因',{exact:true}).fill('项目浏览合成验收');
  await submit(superPage,catalog,'保存授权');
  await superPage.getByRole('cell',{name:'scope-reader',exact:true}).waitFor();
  const grant=(name,action,workspace=alpha,projectId=project,active=true)=>write(superPage,204,catalog,
    {operation:'grant',workspace_id:workspace,project_id:projectId,principal_id:'scope-'+name,
      action,active,reason:'合成范围验收'});
  for(const action of ['operations.read','integration.read']) await grant('reader',action);
  await grant('reader','task.read',beta,null);
  for (const [workspace_id,id,name] of [[alpha,'extra','合成第二项目'],[beta,project,'乙空间同名标识项目']]) {
    await write(superPage,204,catalog,{operation:'project',workspace_id,id,name,owner_id:null,
      kind:'other',active:true,create:true});
  }
  await grant('reader','project.read',alpha,'extra');
  for(const action of ['project.read','task.create','task.release','task.review.create','task.accept','task.control'])
    await grant('operator',action);
  await grant('auditor','task.review.decide');
  await grant('operator','task.create',alpha,null);
  await grant('operator','task.create',beta,null);
  const operator=await login('operator',credentials.operator);
  const newTask=(workspace_id,project_id,external_id,objective)=>write(operator,201,'/v1/tasks',
    {workspace_id,project_id,external_id,objective,role_id:'test-worker'});
  const first=await newTask(alpha,project,'scope-first','合成专项任务甲');
  const second=await newTask(alpha,project,'scope-second','合成专项任务乙');
  const direct=await newTask(alpha,null,'scope-direct','甲空间独立直属任务');
  const other=await newTask(beta,null,'scope-other','乙空间有权直属任务');
  result.catalog={workspaces:[alpha,beta],project,projectKind:'other',tasks:[first.id,second.id]};
  const pathFor=id=>'/v1/workbench/workspace-tasks/'+id;
  const runnerRequest=(status,path,body)=>request(status,path,{token:runner,body});
  async function run(id,role,runner_id,shouldSubmit,outcome='passed') {
    await write(operator,200,pathFor(id)+'/release',{expected_scope_version:1,target_build:'synthetic-RC1',
      target_environment:'local',expectation:'核对本机合成证据',manifest:{digest:sha('[]'),assets:[]}});
    const attempt=await runnerRequest(200,'/v1/claims',{runner_id,role_ids:[role]});
    assert.equal(attempt.task_id,id);
    const fence={runner_id,generation:attempt.generation},path='/v1/attempts/'+attempt.attempt_id;
    await runnerRequest(204,path+'/loaded',{...fence,manifest_digest:attempt.manifest.digest,assets:[],workspace_id:'run-'+runner_id});
    await runnerRequest(204,path+'/start',fence);
    const content=JSON.stringify({build:'synthetic-RC1',role}),digest=sha(content);
    await runnerRequest(204,path+'/evidence',{...fence,digest,content});
    if(shouldSubmit) await runnerRequest(200,path+'/submit',{...fence,outcome,evidence:[{digest,reference:digest+'.json'}]});
    return {attemptId:attempt.attempt_id,path,fence,digest};
  }
  const executed=await run(first.id,'test-worker','scope-worker',true);
  const running=await run(second.id,'test-worker','scope-running',false);
  const event=(await request(200,'/v1/outbox?limit=100',{token:intake})).find(row=>row.task_id===first.id && row.kind==='received');
  assert.ok(event);
  const channel='dingtalk';
  const scheduled=await request(201,'/v1/outbox/'+event.id+'/deliveries',
    {token:intake,body:{channel,destination_ref:'synthetic-destination'}});
  const deliveryPath='/v1/deliveries/'+scheduled.id;
  const sending=await request(200,deliveryPath+'/claim',{token:delivery,body:{channel}});
  await request(200,deliveryPath+'/report',{token:delivery,body:{channel,generation:sending.generation,state:'delivered',
    external_reference:'synthetic-thank-you',detail:'隔离投递夹具回执'}});
  const reader=await login('reader',credentials.reader,'?workspace='+alpha+'#iterations');
  await reader.getByRole('heading',{name:'测试项目',level:1,exact:true}).waitFor();
  await reader.getByRole('cell',{name:'合成第二项目',exact:true}).waitFor();
  assert.equal(await reader.getByRole('cell',{name:'乙空间同名标识项目',exact:true}).count(),0);
  assert.equal(await reader.locator('.project-list table').count(),1);
  assert.equal(await reader.locator('.task-group').count(),0);
  await reader.getByRole('cell',{name:'合成专项测试',exact:true}).click();
  await reader.getByRole('heading',{name:'合成专项测试',level:1,exact:true}).waitFor();
  const projectLink=reader.url();
  for(const task of [first,second]) {
    await reader.getByRole('cell',{name:new RegExp(task.objective)}).click();
    await reader.getByRole('heading',{name:task.objective,exact:true}).waitFor();
    assert.equal(await reader.getByRole('button',{name:'接管任务',exact:true}).count(),0);
    await reader.getByRole('link',{name:'返回项目详情',exact:true}).click();
  }
  await screenshot(reader,'项目内任务列表');
  const detailLink=id=>base+'/workbench?task='+id+'#task';
  await reader.goto(detailLink(first.id));
  await reader.getByRole('heading',{name:first.objective,exact:true}).waitFor();
  const evidence=pathFor(first.id)+'/attempts/'+executed.attemptId+'/evidence/'+executed.digest;
  assert.equal((await request(200,evidence,{page:reader})).build,'synthetic-RC1');
  await screenshot(reader,'项目查看-执行证据');
  await click(reader,'交付回执');
  await reader.getByRole('cell',{name:'synthetic-thank-you',exact:true}).waitFor();
  await request(404,pathFor(direct.id),{page:reader});
  const workspaceList=await request(200,'/v1/workbench/overview?workspace_id='+alpha,{page:reader});
  assert.deepEqual(workspaceList.tasks.map(task=>task.id),[first.id,second.id]);
  await reader.goto(detailLink(direct.id));
  await reader.waitForLoadState('networkidle');
  assert.equal(await reader.getByRole('heading',{name:direct.objective,exact:true}).count(),0);
  await reader.goto(detailLink(first.id));
  await reader.getByRole('heading',{name:first.objective,exact:true}).waitFor();
  await switchWorkspace(reader,beta);
  await reader.getByRole('button',{name:'查看任务 #'+other.id,exact:true}).waitFor();
  assert.equal(new URL(reader.url()).hash,'#tasks');
  assert.equal(await reader.getByText(first.objective,{exact:true}).count(),0);
  await screenshot(reader,'切换工作空间');
  result.projectRead={twoListingsAndDetails:true,directLink:true,sourceEvidence:true,ungrantedDirectDenied:true,
    foreignTaskSwitchToCurrentTaskList:true};
  await reader.goto(projectLink);
  await reader.getByRole('heading',{name:'合成专项测试',level:1,exact:true}).waitFor();
  await reader.getByRole('link',{name:'返回测试项目',exact:true}).click();
  await reader.getByRole('heading',{name:'测试项目',level:1,exact:true}).waitFor();
  assert.equal(new URL(reader.url()).searchParams.get('project'),null);
  assert.equal(await reader.locator('.task-group').count(),0);
  await reader.getByRole('cell',{name:'合成第二项目',exact:true}).click();
  await reader.getByText('当前范围没有可见任务。',{exact:true}).waitFor();
  await switchWorkspace(reader,beta);
  await reader.getByText('当前工作空间没有可见项目。',{exact:true}).waitFor();
  assert.equal(new URL(reader.url()).hash,'#iterations');
  await reader.goto(base+'/workbench?workspace='+beta+'&project='+project+'#project');
  await reader.getByText('该项目在当前空间不可查看。',{exact:true}).waitFor();
  assert.equal(await reader.getByText('乙空间同名标识项目',{exact:true}).count(),0);
  await reader.goto(base+'/workbench?workspace=unknown-scope&project='+project+'#project');
  await reader.getByRole('heading',{name:'测试项目',level:1,exact:true}).waitFor();
  assert.equal(new URL(reader.url()).searchParams.get('project'),null);
  result.catalogNavigation={allAuthorizedProjectsListed:true,projectDeepLink:true,backLinks:true,
    workspaceSwitchClearsProjectDetail:true,unauthorizedProjectWithSameIdHidden:true};

  const records='/v1/workbench/records/';
  const builtInOverview=await request(200,'/v1/workbench/overview?workspace_id='+alpha,{page:superPage});
  assert.deepEqual(builtInOverview.platform_views,['integration.read','operations.read']);
  for(const surface of ['operations','integration']) {
    const data=await request(200,records+surface+'?workspace_id=*',{page:superPage});
    assert.ok(data.records.some(row=>row.task_id===first.id));
  }
  assert.equal((await request(200,'/v1/workbench/summary?workspace_id='+alpha,{page:superPage})).can_view_records,true);
  const ops=await login('reader',credentials.reader,'?workspace='+alpha+'#operations');
  const integration=await login('reader',credentials.reader,'?workspace='+alpha+'#delivery');
  for(const [page,surface] of [[ops,'operations'],[integration,'integration']]) {
    await page.getByRole('button',{name:'查看记录',exact:true}).first().waitFor();
    const all=await request(200,records+surface+'?workspace_id='+alpha,{page});
    assert.deepEqual([...new Set(all.records.map(row=>row.task_id))].sort(),[first.id,second.id].sort());
    const row=all.records.find(record=>record.task_id===first.id &&
      (surface==='operations' || record.kind==='delivery'));
    if(surface==='integration') assert.equal(row.reference,'synthetic-thank-you');
    await page.locator('#records-filter').getByLabel('项目',{exact:true}).selectOption(project);
    await page.locator('#records-filter').getByLabel('状态',{exact:true}).selectOption(row.status);
    await page.locator('#records-filter').getByLabel('任务编号',{exact:true}).fill(String(first.id));
    const localInput=at=>{
      const stamp=new Date(at*1000);
      return new Date(stamp.getTime()-stamp.getTimezoneOffset()*60000).toISOString().slice(0,16);
    };
    await page.locator('#records-filter').getByLabel('开始时间',{exact:true}).fill(localInput(row.at-120));
    await page.locator('#records-filter').getByLabel('结束时间',{exact:true}).fill(localInput(row.at+180));
    const queryResponse=page.waitForResponse(response=>response.url().includes(records+surface) && response.url().includes('task_id='));
    await click(page,'查询记录');
    const filtered=await (await queryResponse).json();
    assert.ok(filtered.records.length);
    assert.ok(filtered.records.every(record=>record.task_id===first.id));
    assert.ok(filtered.records.some(record=>record.key===row.key));
    await page.getByRole('button',{name:'查看记录',exact:true}).first().click();
    await page.getByRole('button',{name:'打开关联任务',exact:true}).waitFor();
    await screenshot(page,surface==='operations'?'运行监督记录':'接入受理记录');
  }
  await request(403,records+'operations?workspace_id=*',{page:ops});
  await grant('reader','operations.read',null,null);
  assert.ok((await request(200,records+'operations?workspace_id=*',{page:ops})).records.length>=2);
  await grant('reader','operations.read',null,null,false);
  const oldRecord=new URL(ops.url());
  assert.ok(oldRecord.searchParams.get('record'));
  await grant('reader','operations.read',alpha,project,false);
  await request(404,records+'operations?'+new URLSearchParams({workspace_id:alpha,
    record:oldRecord.searchParams.get('record')}),{page:ops});
  const revoked=await login('reader',credentials.reader,oldRecord.search+'#operations');
  await revoked.getByText('这条记录已不可见。',{exact:true}).waitFor();
  assert.equal(await revoked.getByRole('button',{name:'打开关联任务',exact:true}).count(),0);
  await screenshot(revoked,'撤权后的旧记录链接');
  assert.ok((await request(200,records+'integration?workspace_id='+alpha,{page:integration})).records.length>=2);
  result.records={twoSurfacesFromFreshLogins:true,projectStatusTaskAndTimeBrowserFilter:true,
    recordDrilldown:true,oldLinkAfterRevocationDenied:true,platformGrantRequired:true,syntheticOutboxReceipt:true};

  const createReview={attempt_id:executed.attemptId,objective:'合成项目独立审核'};
  await write(reader,403,pathFor(first.id)+'/reviews',createReview);
  await write(superPage,403,pathFor(first.id)+'/reviews',createReview);
  const review=await write(operator,200,pathFor(first.id)+'/reviews',createReview);
  const reviewPath='/v1/workbench/workspace-reviews/'+review.id;
  const audit=await run(review.auditor_task_id,'test-auditor','scope-auditor',true);
  const reviewDecision={auditor_attempt_id:audit.attemptId,decision:'approve',note:'合成项目独立审核通过'};
  await write(reader,403,reviewPath+'/decision',reviewDecision);
  const auditor=await login('auditor',credentials.auditor);
  await write(auditor,200,reviewPath+'/decision',reviewDecision);
  await request(403,reviewPath+'/acceptance',{page:reader});
  await operator.goto(detailLink(first.id));
  await click(operator,'验收归档');
  await operator.getByLabel('验收说明',{exact:true}).fill('合成项目验收完成');
  await click(operator,'确认归档原报告');
  await operator.getByRole('button',{name:'查看原报告',exact:true}).waitFor();
  async function progress(page, states, edges, note) {
    const steps=page.getByRole('list',{name:'任务阶段',exact:true});
    await steps.waitFor();
    assert.deepEqual(await steps.locator('li').evaluateAll(nodes=>nodes.map(node=>node.dataset.stage)),states);
    assert.equal(await steps.locator('[data-connection="complete"]').count(),edges);
    if(note) await steps.locator('[aria-current="step"]').getByText(note,{exact:true}).waitFor();
  }
  await progress(operator,['已完成','已完成','已完成','已完成'],3);
  await screenshot(operator,'项目验收归档');
  const control=(await request(200,pathFor(second.id)+'/details',{page:reader})).control;
  const pause={request_key:randomUUID(),expected_version:control.version,attempt_id:running.attemptId,
    generation:running.fence.generation,action:{kind:'take_over',reason:'合成执行接管'}};
  await write(reader,403,pathFor(second.id)+'/control',pause);
  await operator.goto(detailLink(second.id));
  await click(operator,'暂停执行');
  await operator.getByLabel('办理原因',{exact:true}).fill('合成执行请求暂停');
  await submit(operator,pathFor(second.id)+'/control','确认',200);
  await request(204,running.path+'/stop-confirmed',{token:inspector,body:{...running.fence,inspector_id:'synthetic-inspector',
    observed_at:Math.floor(Date.now()/1000),observation:'隔离测试节点停跑回执'}});
  await operator.reload();
  await click(operator,'接管任务');
  await operator.getByLabel('办理原因',{exact:true}).fill('停跑后合成执行接管');
  const taken=await submit(operator,pathFor(second.id)+'/control','确认',200);
  assert.equal(taken.state,'manual');
  await operator.getByRole('button',{name:'交还执行',exact:true}).waitFor();
  await progress(operator,['当前','未开始','未开始','未开始'],0,'等待处理');
  await screenshot(operator,'授权接管');
  const database=new DatabaseSync(dbPath,{readOnly:true});
  try {
    const auditRows=database.prepare('SELECT actor_id,action FROM workspace_task_decisions WHERE task_id IN (?,?) ORDER BY event_id')
      .all(first.id,second.id);
    assert.ok(auditRows.some(row=>row.actor_id==='scope-auditor'));
    assert.ok(auditRows.some(row=>row.actor_id==='scope-operator' && row.action.includes('takeover')));
    result.actions={denied:['review.create','review.decide','acceptance','take_over'],
      performed:['review.create','review.decide','acceptance','pause','take_over'],auditRows};
  } finally {database.close();}
  const legacy=await request(201,'/v1/tasks',{token:intake,body:{project_id:'unconfirmed-project',
    source:'legacy-fixture',external_id:'scope-unmapped-1',objective:'旧项目归属待映射样本',role_id:'test-worker'}});
  const platformCatalog=await request(200,'/v1/workbench/overview',{page:superPage});
  assert.deepEqual(platformCatalog.permissions,[]);
  assert.equal(platformCatalog.unmapped_count,1);
  assert.ok(platformCatalog.workspaces.some(item=>item.id===alpha) && platformCatalog.workspaces.some(item=>item.id===beta));
  await request(403,'/v1/workbench/overview?unmapped=true',{page:reader});
  await request(404,pathFor(legacy.id),{page:reader});
  await superPage.goto(base+'/workbench#unmapped');
  await superPage.getByRole('button',{name:'查看任务 #'+legacy.id,exact:true}).click();
  await superPage.getByRole('heading',{name:'归属待映射',exact:true}).waitFor();
  await superPage.getByText('unconfirmed-project',{exact:true}).waitFor();
  assert.equal((await request(200,pathFor(legacy.id),{page:superPage})).task.workspace_id,undefined);
  await screenshot(superPage,'旧任务待映射');
  await request(404,evidence,{page:superPage});
  await write(superPage,403,pathFor(first.id)+'/reviews',createReview);
  await write(superPage,403,pathFor(second.id)+'/control',pause);
  await request(403,reviewPath+'/acceptance',{page:superPage});
  result.platformCatalog={existingRoleNoGrants:true,legacyTaskPreservedAndReadOnly:true,
    ordinaryCannotReadUnmapped:true,noInheritedEvidenceOrActions:true,emptyWorkspaceGuidance:true};
  const failed=await newTask(alpha,project,'stage-failed','合成执行失败待审核');
  await run(failed.id,'test-worker','stage-failed',true,'failed');
  await operator.goto(detailLink(failed.id));
  await progress(operator,['已完成','当前','未开始','未开始'],0);
  await screenshot(operator,'执行失败不推进验收');
  const returned=await newTask(alpha,project,'stage-returned','合成验收退回');
  const returnedWork=await run(returned.id,'test-worker','stage-returned',true);
  const returnedReview=await write(operator,200,pathFor(returned.id)+'/reviews',
    {attempt_id:returnedWork.attemptId,objective:'合成验收退回前审核'});
  const returnedAudit=await run(returnedReview.auditor_task_id,'test-auditor','stage-return-audit',true);
  const returnedPath='/v1/workbench/workspace-reviews/'+returnedReview.id;
  await write(auditor,200,returnedPath+'/decision',{auditor_attempt_id:returnedAudit.attemptId,
    decision:'approve',note:'审核证据通过'});
  const preview=await request(200,returnedPath+'/acceptance',{page:operator});
  await write(operator,200,returnedPath+'/acceptance',{expected_version:preview.acceptance_version,
    report_identity:preview.report_identity,decision:'return',note:'业务验收退回，请补齐材料'});
  await operator.goto(detailLink(returned.id));
  await progress(operator,['已完成','已完成','当前','未开始'],1,'返工');
  await screenshot(operator,'验收退回停在验收阶段');
  result.stageTimeline={archivedHasThreeCompletedEdges:true,stoppedAtExecution:true,
    failedExecutionDidNotAdvanceAcceptance:true,acceptanceReturnAtAcceptance:true};
  for(let index=0;index<51;index++){
    await newTask(alpha,project,'catalog-page-'+index,'分页合成任务 '+index);
  }
  await reader.goto(base+'/workbench?workspace='+alpha+'&task='+first.id+'#tasks');
  await reader.getByRole('heading',{name:'测试任务',level:1,exact:true}).waitFor();
  assert.equal(new URL(reader.url()).searchParams.get('task'),null);
  await reader.getByRole('button',{name:'加载更多任务',exact:true}).waitFor();
  assert.equal(await reader.locator('.task-group table').count(),1);
  assert.equal(await reader.locator('.task-group tbody tr').count(),50);
  assert.equal(await reader.getByText('分页合成任务 50',{exact:true}).count(),0);
  const input=reader.getByLabel('任务名称或编号',{exact:true});
  const search=async query=>{
    await input.fill(query);
    await click(reader,'搜索');
  };
  await search('合成任务 50');
  await reader.getByText('分页合成任务 50',{exact:true}).waitFor();
  assert.equal(await reader.locator('.task-group tbody tr').count(),1);
  const finalId=await reader.locator('.task-group [data-action=platform_task]').getAttribute('data-value');
  await screenshot(reader,'未加载任务名称搜索命中');
  await search('#'+finalId);
  await reader.getByText('分页合成任务 50',{exact:true}).waitFor();
  assert.equal(await reader.locator('.task-group tbody tr').count(),1);
  await search('#'+other.id);
  await reader.getByText('当前工作空间没有符合搜索条件的任务。',{exact:true}).waitFor();
  await search('分页合成任务');
  await reader.getByRole('button',{name:'加载更多任务',exact:true}).waitFor();
  assert.equal(await reader.locator('.task-group tbody tr').count(),50);
  await click(reader,'加载更多任务');
  await reader.getByText('分页合成任务 50',{exact:true}).waitFor();
  assert.equal(await reader.locator('.task-group tbody tr').count(),51);
  assert.equal(new URL(reader.url()).searchParams.get('q'),'分页合成任务');
  await switchWorkspace(reader,beta);
  await reader.getByText(other.objective,{exact:true}).waitFor();
  assert.equal(new URL(reader.url()).searchParams.get('q'),null);
  assert.equal(await reader.getByText('分页合成任务 50',{exact:true}).count(),0);
  await reader.goto(projectLink);
  await click(reader,'加载更多项目任务');
  await reader.getByText('分页合成任务 50',{exact:true}).waitFor();
  assert.equal(await reader.getByRole('button',{name:'加载更多项目任务',exact:true}).count(),0);
  result.catalogNavigation.taskAndProjectPagination=true;
  result.authorizedSearch={nameBeyondFirstPage:true,exactId:true,filteredPagination:true,
    sameUserOtherWorkspaceHidden:true,resetAtWorkspaceSwitch:true,singleTaskAndProjectTables:true};
  result.revision=(await fetch(base+'/workbench')).headers.get('x-workbench-revision');
  console.log('Scope browser checks passed: '+dir);
} finally {
  await writeFile(join(dir,'result.json'),JSON.stringify(result,null,2));
  await browser?.close();
  child.kill();
}
