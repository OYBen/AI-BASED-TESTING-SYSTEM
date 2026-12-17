import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {createServer} from 'node:http';
import {createHash,randomBytes,randomUUID} from 'node:crypto';
import {mkdir,writeFile} from 'node:fs/promises';
import {join,resolve} from 'node:path';
import {DatabaseSync} from 'node:sqlite';
import {setTimeout as sleep} from 'node:timers/promises';
import {chromium} from 'playwright-core';

const sha = value => createHash('sha256').update(value).digest('hex');
const secret = () => randomBytes(32).toString('hex');
const dir = resolve(process.env.ABTS_WORKBENCH_EVIDENCE || 'artifacts/account-smoke/'+randomUUID().slice(0,8));
const binary = resolve(process.env.ABTS_SMOKE_BIN_DIR || 'artifacts/product-workbench-build/debug',
  'coordinator'+(process.platform==='win32'?'.exe':''));
await mkdir(dir,{recursive:true});
const admin=secret(),intake=secret(),runner=secret();
const mailToken=secret();
const mailbox=[];
const relay=createServer(async (request,response)=>{
  try {
    if (request.method!=='POST' || request.url!=='/mail' || request.headers.authorization!=='Bearer '+mailToken) {
      response.writeHead(403).end();return;
    }
    const chunks=[];
    for await (const chunk of request) chunks.push(chunk);
    const message=JSON.parse(Buffer.concat(chunks).toString('utf8'));
    if (!message.to.endsWith('@example.test')) {response.writeHead(400).end();return;}
    mailbox.push(message);
    response.writeHead(204).end();
  } catch {response.writeHead(400).end();}
});
await new Promise(resolve=>relay.listen(0,'127.0.0.1',resolve));
async function mailLink(email,kind,after=0){
  for(let tries=0;tries<50;tries++){
    const message=mailbox.slice(after).find(item=>item.to===email && item.text.includes('#'+kind+'='));
    if(message) return message.text.split(/\s/).find(word=>word.startsWith('http'));
    await sleep(100);
  }
  throw new Error('expected test message was not received');
}

const env=Object.fromEntries(Object.entries(process.env).filter(([key])=>!key.startsWith('COORDINATOR_')));
const child=spawn(binary,[],{windowsHide:true,env:{...env,COORDINATOR_ADDR:'127.0.0.1:0',
  COORDINATOR_DB:join(dir,'database.sqlite'),COORDINATOR_EVIDENCE_DIR:join(dir,'evidence'),
  COORDINATOR_ENABLE_WORKBENCH:'1',COORDINATOR_ENABLE_WORKSPACE_DIRECT:'1',
  COORDINATOR_WORKBENCH_IDLE_SECONDS:'8',COORDINATOR_WORKSPACE_AUTH_ADMIN_TOKEN:admin,
  COORDINATOR_INTAKE_TOKEN:intake,COORDINATOR_RUNNER_TOKEN:runner,
  COORDINATOR_WORKBENCH_MAIL_RELAY:'http://127.0.0.1:'+relay.address().port+'/mail',COORDINATOR_WORKBENCH_MAIL_RELAY_TOKEN:mailToken},stdio:['ignore','pipe','inherit']});
const done=new Promise(resolve=>child.once('exit',resolve));
let browser;
const checks={};
try {
  const base=await new Promise((resolve,reject)=>{
    let stdout='';
    const timer=setTimeout(()=>reject(new Error('coordinator did not start')),12000);
    child.stdout.on('data',data=>{
      stdout+=data;
      const addr=stdout.match(/coordinator listening on (127\.0\.0\.1:\d+)/)?.[1];
      if(addr){clearTimeout(timer);resolve('http://'+addr);}
    });
    child.once('exit',code=>{clearTimeout(timer);reject(new Error('coordinator exited '+code));});
    child.once('error',error=>{clearTimeout(timer);reject(error);});
  });
  const postHeaders={Origin:base,'X-Workbench-Request':'1'};
  const validActor='identity-acceptance',otherActor='identity-separate',adminActor='identity-administrator';
  const workspace='account-validation',project='mapped-catalog',legacy='legacy-catalog';
  const catalogPath='/v1/asset-catalog/projects/'+legacy+'/revisions';
  const accounts='/v1/workbench/account-admin/accounts';
  const auth='/v1/workbench/auth';
  async function wire(status,path,{token,body,cookie,extra={}}={}){
    const resp=await fetch(base+path,{method:body===undefined?'GET':'POST',headers:{
      ...(token?{Authorization:'Bearer '+token}:{}),...(cookie?{Cookie:cookie}:{}),
      ...(body!==undefined?{'Content-Type':'application/json',...postHeaders}:{}),...extra},
      body:body!==undefined?JSON.stringify(body):undefined,signal:AbortSignal.timeout(6000)});
    const raw=await resp.text();
    assert.equal(resp.status,status,path);
    return raw?JSON.parse(raw):null;
  }
  const superPassword = secret();
  const initialize = '/v1/workbench/account-admin/superadmin/initialize';
  await wire(204,initialize,{token:admin,body:{password:superPassword}});
  await wire(409,initialize,{token:admin,body:{password:secret()}});
  const enrollment='/v1/workspace-auth/local-enrollment';
  const configure=data=>wire(204,enrollment,{token:admin,body:{reason:'本地账户验收试验',enrollment:data}});
  const taskGrant=(principal_id,action,object_id,project_id=null)=>({operation:'permission',principal_id,
    workspace_id:workspace,project_id,object_kind:'task',action,object_id});
  const joinScope=async(principal_id,action,project_id=null)=>configure({operation:'permission',principal_id,
    workspace_id:workspace,project_id,object_kind:project_id?'project':'workspace',action,object_id:project_id||workspace});
  await wire(200,'/v1/workspace-admin/legacy-mappings',{token:admin,body:{workspace_id:workspace,organization_id:'local-org',
    project_id:project,legacy_project_id:legacy,delivery_type:'iteration'}});
  const provision=(username,principal_id,administrator=false)=>wire(201,accounts,{token:admin,body:{username,
    principal_id,display_name:administrator?'李管理员':'王同名',administrator}});
  const invitation=await provision('local-admin',adminActor,true);
  const a=await provision('local-acceptor',validActor);
  const b=await provision('local-viewer',otherActor);
  const oldBearer=secret();
  const oldIdentity={channel:'workbench',issuer:'engineering-fixture',tenant:'local-org',subject:'old-access'};
  await configure({operation:'identity',principal_id:validActor,...oldIdentity});
  await configure({operation:'token',...oldIdentity,audience:'abts-workbench-local',token_sha256:sha(oldBearer),
    expires_at:Math.floor(Date.now()/1000)+3600});
  await wire(401,'/v1/workbench/overview',{token:oldBearer});
  await joinScope(validActor,'task.create');
  for(const action of ['task.read','task.release','task.evidence.read','task.review.create','task.accept','report_snapshot.read'])
    await configure(taskGrant(validActor,action,'*'));
  await configure(taskGrant(otherActor,'task.read','*',project));
  await joinScope(validActor,'asset.catalog.read',project);
  const catalogAccess=secret();
  await wire(201,'/v1/asset-catalog/projects',{token:intake,body:{project_id:legacy,organization_id:'local-org',access_token:catalogAccess}});
  assert.deepEqual(await wire(200,catalogPath,{token:catalogAccess}),[]);
  await wire(401,auth+'/login',{body:{username:'local-admin',password:secret()},extra:{Origin:base}});
  await wire(403,auth+'/login',{body:{username:'local-admin',password:secret()},extra:{Origin:'http://127.0.0.1:1'}});
  checks.mode={ordinary_form:true,legacy_protocol_directory:true,raw_workbench_bearer_denied:true,origin_checked:true};

  browser=await chromium.launch({headless:true,...(process.platform==='win32'?{channel:'chrome'}:{})});
  const sessions=[];
  async function open() {
    const context=await browser.newContext({viewport:{width:1320,height:920}});
    sessions.push(context);
    const page=await context.newPage();
    page.setDefaultTimeout(8000);
    await page.goto(base+'/workbench#workspaces');
    await page.getByRole('heading',{name:'登录测试协作台',exact:true}).waitFor();
    assert.equal(await page.getByLabel('访问凭据').isVisible(),false);
    return page;
  }
  async function activate(page,code,password) {
    await page.getByRole('button',{name:'接受邀请',exact:true}).click();
    await page.getByLabel('管理员发放的一次性开通码').fill(code);
    await page.locator('#account-activate').getByLabel('新密码（至少 15 个字符）').fill(password);
    await page.getByRole('button',{name:'设置密码',exact:true}).click();
    await page.getByText('密码已设置，请使用账号和密码登录。',{exact:true}).waitFor();
  }
  async function login(page,user,password) {
    await page.locator('#account-login').getByLabel('账号',{exact:true}).fill(user);
    await page.locator('#account-login').getByLabel('密码',{exact:true}).fill(password);
    await page.getByRole('button',{name:'登录',exact:true}).click();
    await page.locator('#account-entry').waitFor({state:'hidden'});
    await page.locator('#actor').waitFor({state:'visible'});
  }
  async function accountItem(page,name) {
    await page.locator('#account-menu summary').click();
    await page.getByRole('menuitem',{name,exact:true}).click();
  }
  async function rowItem(row,name) {
    await row.getByText('更多操作',{exact:true}).click();
    await row.getByRole('button',{name,exact:true}).click();
  }
  async function fromBrowser(page,status,path,body) {
    const result=await page.evaluate(async({path,body})=>{
      const response=await fetch(path,{method:body===undefined?'GET':'POST',credentials:'same-origin',
        headers:body===undefined?{}:{'Content-Type':'application/json','X-Workbench-Request':'1'},
        body:body===undefined?undefined:JSON.stringify(body)});
      const raw=await response.text();
      return {status:response.status,body:raw?JSON.parse(raw):null};
    },{path,body});
    assert.equal(result.status,status,path);
    return result.body;
  }
  const adminPassword=secret(),aPassword=secret(),bPassword=secret();
  const adminPage=await open();
  await adminPage.screenshot({path:join(dir,'登录页.png')});
  await activate(adminPage,invitation.activation_code,adminPassword);
  await login(adminPage,'local-admin',adminPassword);
  await accountItem(adminPage,'账户管理');
  await adminPage.getByRole('heading',{name:'账户管理',exact:true}).waitFor();
  await adminPage.getByRole('button',{name:'关闭',exact:true}).click();
  await wire(401,auth+'/activate',{body:{activation_code:invitation.activation_code,password:secret()}});
  const pa=await open(),pb=await open();
  await activate(pa,a.activation_code,aPassword);
  await activate(pb,b.activation_code,bPassword);
  await login(pa,'local-acceptor',aPassword);
  await login(pb,'local-viewer',bPassword);
  const signedA=await fromBrowser(pa,200,auth+'/session');
  const signedB=await fromBrowser(pb,200,auth+'/session');
  assert.deepEqual([signedA.display_name,signedB.display_name,signedA.principal_id,signedB.principal_id],
    ['王同名','王同名',validActor,otherActor]);
  const [cookie]=await pa.context().cookies();
  assert.equal(cookie.httpOnly,true);
  assert.equal(cookie.sameSite,'Strict');
  assert.ok(!(await pa.evaluate(()=>document.cookie)).includes(cookie.name));
  const workbenchCookie=cookie.name+'='+cookie.value;
  await wire(403,'/v1/tasks',{cookie:workbenchCookie,extra:{Origin:'http://127.0.0.1:1'},
    body:{workspace_id:workspace,project_id:null,external_id:'wrong-origin',objective:'Origin check'}});
  await wire(401,'/mcp/workspace',{cookie:workbenchCookie,extra:{Accept:'application/json, text/event-stream'},
    body:{jsonrpc:'2.0',method:'initialize',id:1,params:{protocolVersion:'2025-11-25',capabilities:{},
      clientInfo:{name:'workbench-isolation-check',version:'1'}}}});
  checks.mode.cookie_write_origin_checked=true;
  checks.mode.browser_cookie_rejected_by_mcp=true;
  await pa.reload();
  assert.equal((await fromBrowser(pa,200,auth+'/session')).principal_id,validActor);
  await pa.locator('#account-menu summary').waitFor();
  checks.accounts={bootstrap_activation:true,single_use_activation:true,same_name_distinct_principals:true,
    refresh_reuses_principal:true,http_only_cookie:true,same_site:'Strict'};
  const ordinaryTask=await fromBrowser(pa,201,'/v1/tasks',{workspace_id:workspace,project_id:null,
    external_id:'browser-acceptance',objective:'工作台产品登录后验收'});
  await fromBrowser(pb,404,'/v1/workbench/workspace-tasks/'+ordinaryTask.id);

  async function prepare(taskId,role,suffix,projectId=null){
    const claim=await wire(200,'/v1/claims',{token:runner,body:{runner_id:suffix,role_ids:[role]}});
    assert.equal(claim.task_id,taskId);
    const fence={runner_id:suffix,generation:claim.generation},path='/v1/attempts/'+claim.attempt_id;
    await wire(204,path+'/loaded',{token:runner,body:{...fence,manifest_digest:claim.manifest.digest,assets:[],workspace_id:'run-'+suffix}});
    await wire(204,path+'/start',{token:runner,body:fence});
    const content=JSON.stringify({role,observation:suffix,...(suffix==='account-auditor'?{}:{build:'6.4-RC2'})}), digest=sha(content);
    await wire(204,path+'/evidence',{token:runner,body:{...fence,digest,content}});
    await wire(200,path+'/submit',{token:runner,body:{...fence,outcome:'passed',evidence:[{digest,reference:digest+'.json'}]}});
    return {attempt_id:claim.attempt_id,digest,projectId};
  }
  const pathFor=id=>'/v1/workbench/workspace-tasks/'+id;
  const release={expectation:'Synthetic receipt data matches trusted baseline',manifest:{digest:sha('[]'),assets:[]}};
  const workspaceRelease={...release,expected_scope_version:1,target_build:'6.4-RC1',target_environment:'local-synthetic'};
  await fromBrowser(pa,200,pathFor(ordinaryTask.id)+'/release',workspaceRelease);
  const worker=await prepare(ordinaryTask.id,'test-worker','account-worker');
  await pa.goto(base+'/workbench#workspaces');
  await pa.reload();
  const todo=pa.locator('#platform-page .card').filter({has:pa.getByRole('heading',{name:'由我处理',exact:true})});
  await todo.getByText('待发起独立审核',{exact:true}).waitFor();
  const submitted=pa.locator('.task-group').filter({has:pa.getByRole('heading',{name:'进行中',exact:true})});
  await submitted.getByText('执行结果已提交',{exact:true}).waitFor();
  await todo.getByRole('button',{name:'工作台产品登录后验收',exact:true}).click();
  await pa.getByText('与目标不同',{exact:false}).waitFor();
  await pa.locator('#task-entry').waitFor({state:'hidden'});
  await pa.screenshot({path:join(dir,'已提交目标与实际.png')});
  const mobileTodoContext=await browser.newContext({viewport:{width:390,height:844},isMobile:true,hasTouch:true});
  const mobileTodo=await mobileTodoContext.newPage();
  await mobileTodo.goto(base+'/workbench#workspaces');
  await login(mobileTodo,'local-acceptor',aPassword);
  const mobilePending=mobileTodo.locator('#platform-page .card').filter({has:mobileTodo.getByRole('heading',{name:'由我处理',exact:true})});
  await mobilePending.getByRole('button',{name:'工作台产品登录后验收',exact:true}).click();
  await mobileTodo.getByRole('button',{name:'发起独立审核',exact:true}).click();
  await mobileTodo.getByRole('dialog',{name:'发起独立审核',exact:true}).waitFor();
  await mobileTodo.screenshot({path:join(dir,'手机待办进入审核.png')});
  await mobileTodoContext.close();
  if ((await pa.context().request.get(base+auth+'/session')).status()===401) {
    await pa.reload();
    await login(pa,'local-acceptor',aPassword);
  }
  const reviewCreation = pa.waitForResponse(response=>response.request().method()==='POST' &&
    new URL(response.url()).pathname===pathFor(ordinaryTask.id)+'/reviews');
  await pa.getByRole('button',{name:'发起独立审核',exact:true}).click();
  await pa.getByLabel('Worker 尝试编号').fill(String(worker.attempt_id));
  await pa.getByLabel('审核目标').fill('独立审核样本');
  await pa.getByRole('button',{name:'创建审核任务',exact:true}).click();
  const draft=await (await reviewCreation).json();
  assert.ok(draft.auditor_task_id);
  await pa.goto(base+'/workbench?task='+ordinaryTask.id+'#task');
  await pa.reload();
  await pa.getByText('等待独立审核证据',{exact:true}).waitFor();
  await pa.getByText('责任角色：Auditor',{exact:false}).waitFor();
  await pa.screenshot({path:join(dir,'等待审核证据.png')});
  await fromBrowser(pa,200,pathFor(draft.auditor_task_id)+'/release',workspaceRelease);
  const reviewed=await prepare(draft.auditor_task_id,'test-auditor','account-auditor');
  await pa.goto(base+'/workbench?task='+draft.auditor_task_id+'#task');
  await pa.getByText('缺少可核验的实际构建证据',{exact:true}).waitFor();
  await pa.screenshot({path:join(dir,'实际构建缺证.png')});
  await configure(taskGrant(validActor,'task.read',String(ordinaryTask.id)));
  await configure(taskGrant(otherActor,'task.review.decide',String(ordinaryTask.id)));
  const reviewPath='/v1/workbench/workspace-reviews/'+draft.id;
  await fromBrowser(pb,200,reviewPath+'/decision',{auditor_attempt_id:reviewed.attempt_id,decision:'approve',note:'人工确认独立合成证据'});
  await fromBrowser(pb,403,reviewPath+'/acceptance');
  await pa.goto(base+'/workbench#workspaces');
  await pa.reload();
  await todo.getByText('待验收',{exact:true}).waitFor();
  await todo.getByRole('button',{name:'工作台产品登录后验收',exact:true}).click();
  await pa.getByRole('button',{name:'验收归档',exact:true}).click();
  await pa.getByLabel('验收说明').fill('使用账户登录会话验收');
  await pa.getByRole('button',{name:'确认归档原报告',exact:true}).click();
  await pa.getByRole('button',{name:'查看原报告',exact:true}).waitFor();
  const archived=await fromBrowser(pa,200,reviewPath+'/report');
  assert.equal(archived.business_outcome,'passed');
  assert.equal(archived.source_task_id,ordinaryTask.id);
  await pa.evaluate(()=>scrollTo(0,0));
  await pa.screenshot({path:join(dir,'账户会话归档.png')});
  checks.acceptance={task_id:ordinaryTask.id,review_id:draft.id,state:'archived',forbidden_for_other_account:true};

  const returnedTask=await fromBrowser(pa,201,'/v1/tasks',{workspace_id:workspace,project_id:null,
    external_id:'browser-return',objective:'合成退回核验'});
  await fromBrowser(pa,200,pathFor(returnedTask.id)+'/release',workspaceRelease);
  const returnWorker=await prepare(returnedTask.id,'test-worker','return-worker');
  const returnReview=await fromBrowser(pa,200,pathFor(returnedTask.id)+'/reviews',{attempt_id:returnWorker.attempt_id,objective:'核实缺失的回单来源'});
  await fromBrowser(pa,200,pathFor(returnReview.auditor_task_id)+'/release',workspaceRelease);
  const returnAudit=await prepare(returnReview.auditor_task_id,'test-auditor','return-auditor');
  await configure(taskGrant(otherActor,'task.review.decide',String(returnedTask.id)));
  if ((await pb.context().request.get(base+auth+'/session')).status()===401) {
    await pb.reload();
    await login(pb,'local-viewer',bPassword);
  }
  await fromBrowser(pb,200,'/v1/workbench/workspace-reviews/'+returnReview.id+'/decision',{
    auditor_attempt_id:returnAudit.attempt_id,decision:'request_rework',note:'缺少退款回单来源，需要补证'});
  await pa.goto(base+'/workbench?task='+returnedTask.id+'#task');
  await pa.getByText('缺少退款回单来源，需要补证',{exact:true}).waitFor();
  await pa.getByText('按退回意见补齐证据',{exact:true}).first().waitFor();
  await pa.screenshot({path:join(dir,'审核退回.png')});
  const catalogTask=await wire(201,'/v1/tasks',{token:intake,body:{project_id:legacy,source:'account-smoke',
    external_id:'catalog-source',objective:'给项目目录生成样本证据'}});
  await wire(200,'/v1/tasks/'+catalogTask.id+'/release',{token:intake,body:release});
  const catalogSource=await prepare(catalogTask.id,'test-worker','catalog-source',legacy);
  const asset='本地合成资产内容';
  const revision=await wire(201,'/v1/asset-catalog/revisions',{token:intake,body:{source_project_id:legacy,asset_id:'refund-rule',
    version:'1',digest:sha(asset),source_attempt_id:catalogSource.attempt_id,source_evidence_digest:catalogSource.digest,
    applicable_scope:'refund-fixture',content:asset}});
  await wire(200,'/v1/asset-catalog/revisions/'+revision.id+'/validate',{token:intake,body:{reference:'synthetic:verified'}});
  await pa.getByRole('navigation',{name:'工作台页面'}).getByRole('link',{name:'知识与资产',exact:true}).click();
  await pa.getByRole('button',{name:'读取资产目录',exact:true}).click();
  await pa.getByText('refund-rule · 1',{exact:true}).waitFor();
  assert.equal(await pa.getByLabel('项目资产凭据').count(),0);
  assert.equal((await fromBrowser(pa,200,catalogPath))[0].id,revision.id);
  // Keep B's independent session active for this authorization check.
  await pb.reload();
  const bSession=await pb.context().request.get(base+auth+'/session');
  if (bSession.status()===401) await login(pb,'local-viewer',bPassword);
  await fromBrowser(pb,404,catalogPath);
  checks.catalog={revision_id:revision.id,used_browser_session:true,no_project_credential_field:true,other_account_denied:true};
  await configure({operation:'revoke_permission',principal_id:validActor,workspace_id:workspace,project_id:project,
    object_kind:'project',object_id:project,action:'asset.catalog.read'});
  await fromBrowser(pa,404,catalogPath);
  assert.equal((await fromBrowser(pa,200,auth+'/session')).principal_id,validActor);
  const oldCookie=cookie.name+'='+cookie.value;
  await wire(401,'/v1/workbench/overview',{token:'workbench-session:'+cookie.value});
  await accountItem(pa,'退出登录');
  await pa.getByRole('heading',{name:'登录测试协作台',exact:true}).waitFor();
  await wire(401,auth+'/session',{cookie:oldCookie});
  assert.equal((await pa.context().cookies()).filter(c=>c.name===cookie.name).length,0);
  await login(pa,'local-acceptor',aPassword);
  const beforeExpiry=(await pa.context().cookies()).find(c=>c.name===cookie.name);
  assert.notEqual(beforeExpiry.value,cookie.value);
  await sleep(9200);
  await wire(401,auth+'/session',{cookie:beforeExpiry.name+'='+beforeExpiry.value});
  await pa.reload();
  await pa.getByRole('heading',{name:'登录测试协作台',exact:true}).waitFor();
  await login(pa,'local-acceptor',aPassword);
  const beforeDisable=(await pa.context().cookies()).find(c=>c.name===cookie.name);
  await wire(200,accounts+'/local-acceptor/status',{token:admin,body:{active:false}});
  await wire(401,auth+'/session',{cookie:beforeDisable.name+'='+beforeDisable.value});
  await wire(401,auth+'/login',{body:{username:'local-acceptor',password:aPassword}});
  await wire(200,accounts+'/local-acceptor/status',{token:admin,body:{active:true}});
  await pa.reload();
  await login(pa,'local-acceptor',aPassword);
  const [priorReset]=await pa.context().cookies();
  const resetAdmin=await open();
  await login(resetAdmin,'local-admin',adminPassword);
  await accountItem(resetAdmin,'账户管理');
  const resetRow=resetAdmin.getByRole('dialog').getByRole('row').filter({has:resetAdmin.getByRole('cell',{name:'local-acceptor',exact:true})});
  await rowItem(resetRow,'重置密码');
  await resetAdmin.getByRole('dialog',{name:'重置密码'}).getByRole('button',{name:'确认',exact:true}).click();
  await resetAdmin.getByRole('heading',{name:'临时密码',exact:true}).waitFor();
  const temporary=await resetAdmin.locator('#issued-temp-password').inputValue();
  assert.equal(/^[a-f0-9]{64}$/.test(temporary),true);
  await resetAdmin.getByRole('button',{name:'关闭',exact:true}).click();
  await resetAdmin.locator('#issued-temp-password').waitFor({state:'detached'});
  await wire(401,auth+'/session',{cookie:priorReset.name+'='+priorReset.value});
  await wire(401,auth+'/login',{body:{username:'local-acceptor',password:aPassword}});
  await pa.reload();
  const replacement=secret();
  await pa.locator('#account-username').fill('local-acceptor');
  await pa.locator('#account-password').fill(temporary);
  await pa.getByRole('button',{name:'登录',exact:true}).click();
  await pa.getByRole('heading',{name:'更换临时密码',exact:true}).waitFor();
  await pa.screenshot({path:join(dir,'临时密码首次改密.png')});
  await fromBrowser(pa,403,'/v1/workbench/overview');
  await wire(401,auth+'/login',{body:{username:'local-acceptor',password:temporary}});
  await pa.reload();
  await pa.getByRole('heading',{name:'更换临时密码',exact:true}).waitFor();
  await pa.locator('#change-password').fill(temporary);
  await pa.locator('#change-confirm').fill(temporary);
  await pa.getByRole('button',{name:'保存新密码',exact:true}).click();
  await pa.getByText('新密码至少 15 个字符，且须与原密码不同。',{exact:true}).waitFor();
  await pa.locator('#change-password').fill(replacement);
  await pa.locator('#change-confirm').fill(replacement);
  await pa.getByRole('button',{name:'保存新密码',exact:true}).click();
  await pa.getByText('新密码已设置，请重新登录。',{exact:true}).waitFor();
  await wire(401,auth+'/login',{body:{username:'local-acceptor',password:temporary}});
  await login(pa,'local-acceptor',replacement);
  assert.equal((await fromBrowser(pa,200,auth+'/session')).principal_id,validActor);
  for(let n=0;n<5;n++) await wire(401,auth+'/login',{body:{username:'local-viewer',password:secret()}});
  await wire(401,auth+'/login',{body:{username:'local-viewer',password:bPassword}});
  checks.session={independent_account_isolation:true,permission_revoke_effective_on_next_request:true,
    logout_replay_denied:true,expired_replay_denied:true,disabled_replay_denied:true,
    recovery_preserves_principal:true,password_failure_limit:true};
  const fresh = await open();
  const css = await fresh.context().request.get(base+'/workbench/tabler-1.7.4.min.css');
  assert.equal(css.status(),200);
  assert.match(css.headers()['content-type'],/^text\/css/);
  assert.match((await css.text()).slice(0,200),/Tabler v1\.7\.4/);
  assert.equal(await fresh.getByRole('navigation',{name:'工作台页面'}).isVisible(),false);
  assert.equal(await fresh.locator('#workbench-header').isVisible(),false);
  const style = await fresh.locator('#account-login .btn-primary').evaluate(element => ({
    background:getComputedStyle(element).backgroundColor,
    tabler:getComputedStyle(element).getPropertyValue('--tblr-btn-bg').trim(),
    rules:[...document.styleSheets].some(sheet=>sheet.href?.endsWith('/tabler-1.7.4.min.css') && sheet.cssRules.length>0)
  }));
  assert.ok(style.tabler && style.rules);
  const pending = await provision('reserved-demo', 'reserved-principal');
  const name = 'invited-demo', invitedPrincipal = 'invited-person';
  const initialPassword = secret(), newPassword = secret();
  const accountInput = {username:name,display_name:'受邀试用人员',principal_id:invitedPrincipal};
  assert.equal(await fresh.getByRole('button',{name:'创建账号',exact:true}).count(),0);
  assert.equal(await fresh.locator('#account-register').count(),0);
  await wire(404,auth+'/register',{body:{username:name,password:initialPassword}});
  await wire(401,accounts,{body:accountInput});
  const inviter = await open();
  await login(inviter,'local-admin',adminPassword);
  await accountItem(inviter,'账户管理');
  await inviter.getByRole('button',{name:'登记人员账号',exact:true}).click();
  await inviter.getByLabel('登录账号').fill(name);
  await inviter.getByLabel('核验后的姓名').fill(accountInput.display_name);
  await inviter.getByLabel('稳定平台主体').fill(invitedPrincipal);
  const invitationResponse = inviter.waitForResponse(response=>
    response.request().method()==='POST' && new URL(response.url()).pathname===accounts);
  await inviter.getByRole('button',{name:'创建开通码',exact:true}).click();
  const issued = await invitationResponse;
  assert.equal(issued.status(),201);
  const invited = await issued.json();
  await inviter.getByRole('heading',{name:'一次性开通码',exact:true}).waitFor();
  await inviter.getByRole('button',{name:'关闭',exact:true}).click();
  await activate(fresh,invited.activation_code,initialPassword);
  await login(fresh,name,initialPassword);
  const invitedIdentity = await fromBrowser(fresh,200,auth+'/session');
  assert.equal(invitedIdentity.principal_id,invitedPrincipal);
  assert.equal(invitedIdentity.administrator,false);
  await fromBrowser(fresh,403,accounts,{...accountInput,username:'unapproved-create'});
  await wire(404,auth+'/recover',{body:{username:name,recovery_key:secret(),password:secret()}});
  await wire(404,auth+'/recovery-key',{body:{password:initialPassword}});
  await fromBrowser(fresh,401,auth+'/email/bind',{email:'demo@example.test',password:secret()});
  await wire(202,auth+'/email/request-reset',{body:{email:'demo@example.test'}});
  assert.equal(mailbox.length,0);
  await accountItem(fresh,'账户邮箱');
  await fresh.getByLabel('邮箱',{exact:true}).fill('demo@example.test');
  await fresh.getByLabel('当前密码',{exact:true}).fill(initialPassword);
  await fresh.getByRole('button',{name:'发送验证链接',exact:true}).click();
  await fresh.getByText('请到邮箱打开验证链接。已有待验证链接时，请使用原邮件。',{exact:true}).waitFor();
  const verifyUrl=await mailLink('demo@example.test','verify-email');
  assert.equal((await fromBrowser(fresh,200,auth+'/session')).verified_email,null);
  const recovering=await open();
  await recovering.goto(verifyUrl);
  await recovering.getByRole('heading',{name:'确认账户邮箱',exact:true}).waitFor();
  assert.equal(new URL(recovering.url()).hash,'');
  await recovering.getByRole('button',{name:'确认绑定邮箱',exact:true}).click();
  await recovering.getByText('邮箱已验证，可以用于找回密码。',{exact:true}).waitFor();
  const verifyToken=new URL(verifyUrl).hash.split('=')[1];
  await wire(401,auth+'/email/verify',{body:{token:verifyToken}});
  const known=await fromBrowser(fresh,200,auth+'/session');
  assert.equal(known.verified_email,'demo@example.test');
  const isolated=await fromBrowser(fresh,200,'/v1/workbench/overview');
  assert.deepEqual(isolated.permissions,[]);
  await fromBrowser(fresh,404,pathFor(ordinaryTask.id));
  await fromBrowser(fresh,403,accounts);
  const [prior]=await fresh.context().cookies();
  const old=prior.name+'='+prior.value;
  await recovering.getByRole('button',{name:'找回密码',exact:true}).click();
  await recovering.getByRole('button',{name:'发送重置链接',exact:true}).waitFor();
  await recovering.screenshot({path:join(dir,'找回密码.png')});
  await recovering.getByLabel('已验证邮箱',{exact:true}).fill('unregistered@example.test');
  await recovering.getByRole('button',{name:'发送重置链接',exact:true}).click();
  const generic='如果该邮箱已验证且可以接收邮件，你将收到一封重置邮件。';
  await recovering.getByText(generic,{exact:true}).waitFor();
  await recovering.getByLabel('已验证邮箱',{exact:true}).fill('demo@example.test');
  await recovering.getByRole('button',{name:'发送重置链接',exact:true}).click();
  await recovering.getByText(generic,{exact:true}).waitFor();
  const resetUrl=await mailLink('demo@example.test','reset-email');
  const resetToken=new URL(resetUrl).hash.split('=')[1];
  assert.equal(mailbox.some(message=>message.to==='unregistered@example.test'),false);
  for(let n=0;n<5;n++) await wire(202,auth+'/email/request-reset',{body:{email:'demo@example.test'}});
  assert.equal(mailbox.filter(message=>message.text.includes('#reset-email=')).length,1);
  await recovering.goto(resetUrl);
  await recovering.getByRole('heading',{name:'设置新密码',exact:true}).waitFor();
  assert.equal(new URL(recovering.url()).hash,'');
  await recovering.locator('#reset-password').fill(newPassword);
  await recovering.locator('#reset-confirm').fill(newPassword);
  await wire(200,auth+'/session',{cookie:old});
  await recovering.getByRole('button',{name:'重置密码',exact:true}).click();
  await recovering.getByText('新密码已设置，请重新登录。',{exact:true}).waitFor();
  await wire(401,auth+'/session',{cookie:old});
  await wire(401,auth+'/login',{body:{username:name,password:initialPassword}});
  await wire(401,auth+'/email/reset',{body:{token:resetToken,password:secret()}});
  await login(recovering,name,newPassword);
  assert.equal((await fromBrowser(recovering,200,auth+'/session')).principal_id,invitedIdentity.principal_id);
  const fixtureDb=new DatabaseSync(join(dir,'database.sqlite'));
  try {
    fixtureDb.prepare('UPDATE workbench_accounts SET invitation_expires_at=0 WHERE username=?').run('reserved-demo');
    fixtureDb.prepare("DELETE FROM workbench_login_throttle WHERE bucket LIKE 'email-reset:%'").run();
  } finally {fixtureDb.close();}
  await wire(401,auth+'/activate',{body:{activation_code:pending.activation_code,password:secret()}});
  const sent=mailbox.length;
  await wire(202,auth+'/email/request-reset',{body:{email:'demo@example.test'}});
  const expiring=await mailLink('demo@example.test','reset-email',sent);
  const timeBox=new DatabaseSync(join(dir,'database.sqlite'));
  try {
    timeBox.prepare("UPDATE workbench_email_links SET expires_at=0 WHERE username=? AND purpose='reset'").run(name);
    assert.equal(timeBox.prepare("SELECT COUNT(*) AS n FROM pragma_table_info('workbench_accounts') WHERE name LIKE 'recovery_%'").get().n,0);
  } finally {timeBox.close();}
  await wire(401,auth+'/email/reset',{body:{token:new URL(expiring).hash.split('=')[1],password:secret()}});
  await wire(409,accounts,{token:admin,body:{...accountInput,username:'RESERVED-DEMO',principal_id:'distinct-person'}});
  await pa.reload();
  if ((await pa.context().request.get(base+auth+'/session')).status()===401) await login(pa,'local-acceptor',replacement);
  await pa.goto(base+'/workbench?task='+ordinaryTask.id+'#task');
  await pa.reload();
  const evidenceButton=pa.getByRole('button',{name:'执行证据',exact:true});
  await evidenceButton.click();
  await pa.getByText(worker.digest,{exact:true}).waitFor();
  await pa.getByRole('button',{name:'关闭',exact:true}).click();
  await pa.screenshot({path:join(dir,'已登录任务桌面.png')});
  const mobile = await browser.newContext({viewport:{width:390,height:844},isMobile:true,hasTouch:true});
  const mobilePage = await mobile.newPage();
  await mobilePage.goto(base+'/workbench?task='+ordinaryTask.id+'#task');
  await mobilePage.screenshot({path:join(dir,'登录页390.png')});
  await login(mobilePage,'local-acceptor',replacement);
  const mobileEvidence = mobilePage.getByRole('button',{name:'执行证据',exact:true});
  await mobileEvidence.waitFor();
  assert.equal(await mobilePage.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
  await mobilePage.screenshot({path:join(dir,'已登录任务390.png')});
  checks.enrollment={public_signup_ui_and_route_removed:true,anonymous_and_ordinary_provision_denied:true,
    system_provisioning:true,browser_admin_invitation_and_activation:true,duplicate_username_rejected:true,
    invited_principal_preserved:true,invited_account_has_no_default_permissions:true};
  checks.password_recovery={admin_temporary_password_once:true,temporary_session_cannot_access_business:true,
    mandatory_password_change:true,retired_recovery_key_routes:true,email_binding_requires_current_password:true,
    email_proof_required:true,generic_request_for_unknown_email:true,browser_email_reset:true,
    previous_password_and_cookie_revoked:true,replay_and_expired_email_link_denied:true,expired_invitation_rejected:true};
  checks.tabler={version:'1.7.4',local_css_http_200:true,css_rules_applied:true,
    stylesheet_sha256:sha(await css.body()),authenticated_shell_hidden_before_login:true,
    desktop_and_390px_task_verified:true,evidence_full_digest_in_detail:true};
  const superPage = await open();
  await login(superPage,'superadmin',superPassword);
  const superIdentity = await fromBrowser(superPage,200,auth+'/session');
  assert.equal(superIdentity.superadministrator,true);
  const superOverview = await fromBrowser(superPage,200,'/v1/workbench/overview');
  assert.deepEqual(superOverview.permissions,[]);
  assert.ok(superOverview.tasks.some(task=>task.id===ordinaryTask.id));
  assert.equal((await fromBrowser(superPage,200,pathFor(ordinaryTask.id))).task.id,ordinaryTask.id);
  assert.deepEqual((await fromBrowser(superPage,200,pathFor(ordinaryTask.id)+'/details')).attempts,[]);
  await accountItem(superPage,'平台管理');
  const settings = superPage.locator('.settings-card');
  await settings.getByText('内置超级管理员',{exact:true}).waitFor();
  await superPage.screenshot({path:join(dir,'平台管理.png')});
  const managed = settings.getByRole('row').filter({has:superPage.getByText(name,{exact:true})});
  await rowItem(managed,'停用');
  await superPage.getByRole('dialog',{name:'停用账户'}).getByRole('button',{name:'确认',exact:true}).click();
  await rowItem(managed,'启用');
  await superPage.getByRole('dialog',{name:'启用账户'}).getByRole('button',{name:'确认',exact:true}).click();
  await managed.getByRole('button',{name:'停用',exact:true,includeHidden:true}).waitFor({state:'attached'});
  const invitedRow = settings.getByRole('row').filter({has:superPage.getByText(name,{exact:true})});
  await rowItem(invitedRow,'设为管理员');
  await superPage.getByRole('dialog').getByRole('button',{name:'设为管理员',exact:true}).click();
  await invitedRow.getByRole('button',{name:'撤销管理员',exact:true,includeHidden:true}).waitFor({state:'attached'});
  await rowItem(invitedRow,'撤销管理员');
  await superPage.getByRole('dialog').getByRole('button',{name:'撤销管理员',exact:true}).click();
  await invitedRow.getByRole('button',{name:'设为管理员',exact:true,includeHidden:true}).waitFor({state:'attached'});
  await settings.getByRole('link',{name:'业务权限',exact:true}).click();
  await rowItem(invitedRow,'业务授权');
  const editor=superPage.locator('#settings-editor');
  await editor.getByRole('heading',{name:'业务授权',exact:true}).waitFor();
  await editor.getByLabel('工作空间 ID',{exact:true}).fill(workspace);
  await editor.getByRole('button',{name:'取消',exact:true}).click();
  await editor.waitFor({state:'hidden'});
  await rowItem(invitedRow,'业务授权');
  await superPage.getByLabel('工作空间 ID',{exact:true}).fill(workspace);
  await superPage.getByRole('button',{name:'保存授权',exact:true}).click();
  await superPage.getByText('请填写此项。',{exact:true}).first().waitFor();
  assert.equal(await superPage.getByLabel('工作空间 ID',{exact:true}).inputValue(),workspace);
  assert.equal(await superPage.getByLabel('权限动作（如 task.read）').getAttribute('aria-invalid'),'true');
  await superPage.screenshot({path:join(dir,'平台设置表单校验.png')});
  await superPage.getByLabel('工作空间 ID',{exact:true}).fill(workspace);
  await superPage.getByLabel('权限动作（如 task.read）').fill('task.read');
  await superPage.getByLabel('对象种类（如 task）').fill('task');
  await superPage.getByLabel('对象 ID（所有同类对象填写 *）').fill(String(ordinaryTask.id));
  await superPage.getByLabel('授权原因').fill('验证受邀人员只获指定任务读权限');
  await superPage.getByLabel('工作空间 ID',{exact:true}).fill('scope-not-registered');
  await superPage.getByRole('button',{name:'保存授权',exact:true}).click();
  await editor.locator('#settings-error').filter({hasText:'HTTP 404'}).waitFor();
  assert.equal(await editor.getByLabel('工作空间 ID',{exact:true}).inputValue(),'scope-not-registered');
  await superPage.getByLabel('工作空间 ID',{exact:true}).fill(workspace);
  await superPage.getByRole('button',{name:'保存授权',exact:true}).click();
  await settings.getByRole('heading',{name:'业务权限',exact:true}).waitFor();
  await editor.waitFor({state:'hidden'});
  const granted = await open();
  await login(granted,name,newPassword);
  await fromBrowser(granted,200,pathFor(ordinaryTask.id));
  const grant = {workspace_id:workspace,project_id:null,action:'task.read',object_kind:'task',
    object_id:String(ordinaryTask.id),active:false,reason:'验证撤销后立即拒绝'};
  await fromBrowser(superPage,204,accounts+'/'+name+'/permissions',grant);
  await fromBrowser(granted,404,pathFor(ordinaryTask.id));
  await fromBrowser(superPage,403,accounts+'/superadmin/permissions',{...grant,active:true});
  for (const [action,body] of [['status',{active:false}],['role',{administrator:false}],['recovery',{}]]) {
    await fromBrowser(superPage,403,accounts+'/superadmin/'+action,body);
    await wire(403,accounts+'/superadmin/'+action,{token:admin,body});
  }
  await wire(403,enrollment,{token:admin,body:{reason:'检查内置主体不可停用',
    enrollment:{operation:'set_principal_active',principal_id:superIdentity.principal_id,active:false}}});
  const regularAdmin = await open();
  await login(regularAdmin,'local-admin',adminPassword);
  await fromBrowser(regularAdmin,403,accounts+'/'+name+'/role',{administrator:true});
  await fromBrowser(regularAdmin,403,accounts+'/'+name+'/permissions',grant);
  await fromBrowser(regularAdmin,403,initialize,{password:secret()});
  const verifiedDb = new DatabaseSync(join(dir,'database.sqlite'),{readOnly:true});
  try {
    assert.equal(verifiedDb.prepare('SELECT COUNT(*) AS n FROM workbench_accounts WHERE superadministrator=1').get().n,1);
    for (const action of ['grant_admin','revoke_admin']) assert.equal(verifiedDb.prepare(
      'SELECT COUNT(*) AS n FROM workbench_account_events WHERE actor_id=? AND username=? AND action=?'
    ).get(superIdentity.principal_id,name,action).n,1);
    assert.equal(verifiedDb.prepare(
      "SELECT COUNT(*) AS n FROM workspace_authorization_audit WHERE principal_id=? AND action IN ('permission.grant:task.read','permission.revoke:task.read')"
    ).get(superIdentity.principal_id).n,2);
  } finally { verifiedDb.close(); }
  checks.superadmin = {unique:true,initialization_once:true,browser_platform_management:true,ordinary_account_disabled_and_reenabled:true,
    role_grant_and_revoke:true,object_grant_and_revoke:true,admin_changes_audited:true,protected_from_deactivation:true,
    regular_admin_cannot_manage_roles_or_grants:true,catalog_read_without_action_or_evidence_grants:true};

  const navLinks = await superPage.locator('#platform-nav a').count();
  assert.equal(navLinks,8);
  assert.equal(await superPage.locator('.page > .page-wrapper .page-body .container-xl').count(),1);
  await pa.reload();
  if ((await pa.context().request.get(base+auth+'/session')).status()===401) await login(pa,'local-acceptor',replacement);
  await pa.getByRole('button',{name:'执行证据',exact:true}).waitFor();
  assert.equal(await pa.locator('.card > .card-header .card-title').count()>0,true);
  assert.equal(await pa.locator('.table-responsive .table.table-vcenter').count()>0,true);
  await superPage.getByRole('navigation',{name:'工作台页面'}).getByRole('link',{name:'工作空间',exact:true}).click();
  await superPage.getByRole('heading',{name:'工作空间',exact:true}).waitFor();
  await superPage.screenshot({path:join(dir,'Tabler工作空间.png')});
  const toggle = mobilePage.getByRole('button',{name:'打开工作台导航',exact:true});
  assert.equal(await mobilePage.locator('#platform-nav').isVisible(),false);
  await toggle.click();
  assert.equal(await mobilePage.locator('#platform-nav-toggle').getAttribute('aria-expanded'),'true');
  assert.equal(await mobilePage.locator('#platform-nav a:visible').count(),8);
  await mobilePage.screenshot({path:join(dir,'Tabler移动导航.png')});
  // Use a distinct cookie jar from the task account.
  const mobileAdminContext = await browser.newContext({viewport:{width:390,height:844},isMobile:true,hasTouch:true});
  const admin390 = await mobileAdminContext.newPage();
  await admin390.goto(base+'/workbench#administration');
  await login(admin390,'superadmin',superPassword);
  await admin390.locator('.settings-card').getByText('内置超级管理员',{exact:true}).waitFor();
  assert.equal(await admin390.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
  assert.equal(await admin390.locator('.settings-card .table-responsive').evaluate(element=>getComputedStyle(element).overflowX),'auto');
  const row390 = admin390.locator('.settings-card').getByRole('row').filter({has:admin390.getByText(name,{exact:true})});
  await row390.getByText('更多操作',{exact:true}).waitFor();
  await row390.getByText('普通用户',{exact:true}).waitFor();
  await row390.getByText('已启用',{exact:true}).waitFor();
  await row390.getByText('更多操作',{exact:true}).click();
  await row390.getByRole('button',{name:'停用',exact:true}).waitFor();
  await row390.getByText('更多操作',{exact:true}).click();
  await admin390.locator('#account-menu summary').click();
  await admin390.getByRole('menuitem',{name:'账户邮箱',exact:true}).waitFor();
  await admin390.getByRole('menuitem',{name:'退出登录',exact:true}).waitFor();
  await admin390.locator('#account-menu summary').click();
  const mobileTable=admin390.locator('.settings-card .table-responsive');
  assert.equal(await mobileTable.evaluate(element=>element.scrollWidth<=element.clientWidth+1),true);
  assert.equal(await mobileTable.evaluate(element=>element.scrollLeft),0);
  await admin390.screenshot({path:join(dir,'Tabler移动设置.png')});
  await pa.getByRole('navigation',{name:'工作台页面'}).getByRole('link',{name:'工作空间',exact:true}).click();
  await pa.locator('.task-group .card-table').first().waitFor();
  await pa.screenshot({path:join(dir,'Tabler任务列表.png'),fullPage:true});
  checks.lifecycle={submitted_stays_in_progress:true,waiting_auditor_evidence:true,review_return_with_reason:true,workspace_todo_to_archive:true,mobile_todo_to_review:true,actual_build_mismatch_and_missing:true,secondary_task_lookup:true};
  checks.tabler.grouped_task_list=true;
  checks.tabler.mobile_settings_table=true;
  checks.tabler.field_validation_and_input_preservation=true;
  checks.tabler.inline_settings_and_cancel=true;
  checks.tabler.common_shell=true;
  checks.tabler.navigation_count=navLinks;
  checks.tabler.mobile_navigation_toggle=true;
  await writeFile(join(dir,'result.json'),JSON.stringify(checks,null,2)+'\n');
  console.log(JSON.stringify({artifact:join(dir,'result.json'),checks}));
}finally{
  if(browser) await browser.close();
  child.kill();
  await done;
  relay.close();
}
